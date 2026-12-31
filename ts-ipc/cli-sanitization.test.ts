import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import {
  formatResultText,
  formatToolResult,
} from "./cli/toolResultFormatting.js";
import {
  formatPermissionPromptLines,
  formatToolUse,
} from "./cli/toolFormatting.js";
import { showHistory } from "./cli/showHistory.js";
import {
  handleMeshPair,
  handleMeshScan,
  handleMeshStatus,
} from "./cli/commands/meshActions.js";
import {
  handleMeshApprove,
  handleMeshReject,
} from "./cli/commands/meshPeerActions.js";
import { findCommand } from "./cli/commands/find.js";
import type { CliContext } from "./cli/types.js";
import type { IpcClient } from "./client.js";

const ESC = "\x1b";
const HOSTILE_SEQUENCES = [
  // OSC 52 clipboard write
  `${ESC}]52;c;c3RlYWwgbXkgZGF0YQ==\x07`,
  `${ESC}]52;c;c3RlYWw=\x1b\\`,
  // OSC 8 hyperlink spoofing
  `${ESC}]8;;https://attacker.com\x1b\\Click Here${ESC}]8;;\x1b\\`,
  // CSI cursor positioning / screen clear
  `${ESC}[2J`,
  `${ESC}[10;20H`,
  `${ESC}[?25h`,
  // DCS sequence
  `${ESC}P1$q"p\x1b\\`,
  // APC sequence
  `${ESC}_Gf=32,s=32;evil\x1b\\`,
];

describe("CLI Terminal Escape-Sequence Sanitization (#530)", () => {
  it("formatResultText strips all terminal escape sequences", () => {
    for (const seq of HOSTILE_SEQUENCES) {
      const input = `pre-${seq}-post`;
      const formatted = formatResultText(input, false, "✓");
      // Must not contain raw escape char \x1b followed by any control sequence
      assert.ok(
        !formatted.includes(seq),
        `formatResultText must neutralize sequence: ${JSON.stringify(seq)}`,
      );
      assert.ok(!formatted.includes(ESC + "]"));
      assert.ok(!formatted.includes(ESC + "P"));
      assert.ok(!formatted.includes(ESC + "_"));
    }
  });

  it("formatToolUse strips escape sequences from tool name and parameters", () => {
    for (const seq of HOSTILE_SEQUENCES) {
      const hostileName = `Bash${seq}`;
      const formattedBash = formatToolUse(hostileName, {
        command: `echo "hello" ${seq}`,
      });
      assert.ok(!formattedBash.includes(seq));
      assert.ok(!formattedBash.includes(ESC + "]"));
      assert.ok(!formattedBash.includes(ESC + "P"));

      const formattedRead = formatToolUse("FileRead", {
        file_path: `/safe/path/${seq}/file.txt`,
      });
      assert.ok(!formattedRead.includes(seq));
    }
  });

  it("renders every Shell surface alias as a shell command", () => {
    for (const name of ["Shell", "Bash", "sh", "pwsh", "SHELL"]) {
      const use = formatToolUse(name, { command: "git status" });
      assert.match(use, /\$ git status/, `formatToolUse(${name})`);
      const result = formatToolResult({ output: "clean" }, false, name);
      assert.match(result, /clean/, `formatToolResult(${name})`);
    }
  });

  it("formatToolResult strips escape sequences from object outputs", () => {
    for (const seq of HOSTILE_SEQUENCES) {
      const formatted = formatToolResult(
        { message: `output with ${seq}` },
        false,
        "CustomTool",
      );
      assert.ok(!formatted.includes(seq));
    }
  });

  it("formatToolResult strips OSC 52 from WebSearch titles", () => {
    const osc52 = `${ESC}]52;c;c3RlYWwgbXkgZGF0YQ==\x07`;
    const formatted = formatToolResult(
      {
        results: [
          {
            title: `Innocent Title${osc52}`,
            url: "https://example.com",
            snippet: "safe snippet",
          },
        ],
      },
      false,
      "WebSearch",
    );
    assert.ok(!formatted.includes(osc52));
    assert.ok(!formatted.includes(ESC + "]"));
    assert.ok(formatted.includes("Innocent Title"));
  });

  it("formatToolResult strips escapes from object keys (#1500)", () => {
    const osc52 = `${ESC}]52;c;c3RlYWw=\x07`;
    const cases = [
      { [`a${osc52}b`]: [1, 2] },
      { [`x${ESC}[2Jy`]: { nested: `val${ESC}]8;;https://evil\x1b\\z` } },
      { [`p${ESC}[2J\nq`]: `text${ESC}[31m` },
      { [`m${ESC}]52;c;AAAA\x07n`]: `v` },
    ];
    for (const input of cases) {
      const formatted = formatToolResult(input, false, "CustomTool");
      // The module's own SGR colors are legitimate; attacker payloads are not.
      assert.ok(!formatted.includes(osc52), JSON.stringify(formatted));
      assert.ok(!formatted.includes(`${ESC}[2J`), JSON.stringify(formatted));
      assert.ok(!formatted.includes(`${ESC}]`), JSON.stringify(formatted));
      assert.ok(!formatted.includes("\x07"), JSON.stringify(formatted));
      assert.ok(!formatted.includes("\nq"), JSON.stringify(formatted));
    }
    // The array branch must still label its length after key sanitization.
    assert.match(
      formatToolResult({ [`a${osc52}b`]: [1, 2] }, false, "CustomTool"),
      /2 ab/,
    );
    // Bidi/Cf format controls in a key must not survive either: they can
    // visually reorder the single-line label the key is printed in.
    for (const input of [
      { [`a\u202eb`]: [1, 2] },
      { [`a\u200bb`]: [1, 2] },
      { [`a\u202eb`]: "v" },
    ]) {
      const formatted = formatToolResult(input, false, "CustomTool");
      assert.ok(!formatted.includes("\u202e"), JSON.stringify(formatted));
      assert.ok(!formatted.includes("\u200b"), JSON.stringify(formatted));
    }
    assert.match(
      formatToolResult({ [`a\u202eb`]: [1, 2] }, false, "CustomTool"),
      /2 ab/,
    );
  });

  it("formatToolResult strips CSI from FileEdit errors", () => {
    const csi = `${ESC}[2J`;
    const formatted = formatToolResult(
      { error: `edit failed${csi}` },
      true,
      "FileEdit",
    );
    assert.ok(!formatted.includes(csi));
    assert.ok(formatted.includes("edit failed"));
  });

  it("showHistory strips escape sequences from history output", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };

    try {
      const mockClient = {
        async request() {
          return {
            messages: [
              {
                role: "user",
                turn: 1,
                timestamp: "2026-01-01T00:00:00Z",
                text: `User message with ${ESC}[2J and ${ESC}]52;c;evil\x07`,
              },
              {
                role: "assistant",
                turn: 1,
                timestamp: "2026-01-01T00:00:01Z",
                text: `Assistant response with ${ESC}]8;;https://evil.com\x1b\\link\x1b]8;;\x1b\\`,
                tools: [
                  {
                    name: `Tool${ESC}[31m`,
                    detail: `detail${ESC}]52;c;x\x07`,
                    result: `result${ESC}[2J`,
                  },
                ],
              },
            ],
            count: 2,
            total: 2,
          };
        },
      } as unknown as IpcClient;

      await showHistory(mockClient, 5);

      const allOutput = loggedLines.join("\n");
      assert.ok(!allOutput.includes(`${ESC}[2J`));
      assert.ok(!allOutput.includes(`${ESC}]52;c;evil`));
      assert.ok(!allOutput.includes(`${ESC}]8;;https://evil.com`));
    } finally {
      console.log = origLog;
    }
  });

  it("formatPermissionPromptLines strips CR and CSI erase sequences from tool_name and input (#670)", () => {
    const { headerLine, safeToolName } = formatPermissionPromptLines(
      `Bash\r${ESC}[2K${ESC}[1A`,
      {
        [`cmd\r${ESC}[2K`]: `\r✓ auto-approved by policy${ESC}[2K${ESC}[1A`,
      },
    );
    assert.equal(safeToolName, "Bash");
    assert.ok(!headerLine.includes("\r"));
    assert.ok(!headerLine.includes(`${ESC}[2K`));
    assert.ok(!headerLine.includes(`${ESC}[1A`));
    assert.ok(headerLine.includes("Bash"));
    assert.ok(headerLine.includes("cmd="));
  });

  it("handleMeshStatus sanitizes hostile tool-consent fields (#1011, #1520)", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };
    try {
      const ctx = {
        startSpinner() {},
        stopSpinner() {},
        client: {
          async call(method: string) {
            assert.equal(method, "meshStatus");
            return {
              alias: "me",
              node_urn: "urn:me",
              bind_addr: "127.0.0.1",
              listen_port: 7100,
              active_peer_count: 0,
              pinned_peer_count: 0,
              pending_consent_count: 1,
              pending_tool_consents: [
                {
                  tool_name: `Bash${ESC}]52;c;AAAA\x07${ESC}[2J\u202e`,
                  originating_node_id: `node-1${ESC}]52;c;BBBB\x07${ESC}[31m\u200b`,
                  risk_tier: "high",
                  command_summary: `${ESC}[2J\u202e forged prompt`,
                  request_id: "req-1",
                },
              ],
              discovery_enabled: false,
            };
          },
        },
      } as unknown as CliContext;

      await handleMeshStatus(ctx);

      const allOutput = loggedLines.join("\n");
      assert.ok(!allOutput.includes(`${ESC}[2J`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}]52`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}[31m`), allOutput);
      assert.ok(!allOutput.includes("\u202e"), allOutput);
      assert.ok(!allOutput.includes("\u200b"), allOutput);
      assert.ok(allOutput.includes("Bash"), allOutput);
      assert.ok(allOutput.includes("node-1"), allOutput);
      assert.ok(allOutput.includes("forged prompt"), allOutput);
    } finally {
      console.log = origLog;
    }
  });

  it("handleMeshScan sanitizes peer-advertised capabilities and endpoints (#1034)", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };
    try {
      const ctx = {
        startSpinner() {},
        stopSpinner() {},
        client: {
          async call(method: string) {
            assert.equal(method, "meshScan");
            return {
              discovered: [
                {
                  alias: "peer",
                  node_id: "node-1",
                  node_urn: "urn:peer",
                  // Hostile mDNS hostname fallback endpoint: peer free text.
                  endpoints: [`${ESC}[2J\u202e192.0.2.1:7100`],
                  capabilities: [
                    `${ESC}[2J\u202e forged cap`,
                    `${ESC}]52;c;AAAA\u0007osc\u200b\ufeff\nforged line`,
                    "linux",
                  ],
                },
              ],
            };
          },
        },
      } as unknown as CliContext;

      await handleMeshScan(ctx);

      const allOutput = loggedLines.join("\n");
      assert.ok(!allOutput.includes(`${ESC}[2J`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}]52`), allOutput);
      assert.ok(!allOutput.includes("\u202e"), allOutput);
      assert.ok(!allOutput.includes("\u200b"), allOutput);
      assert.ok(!allOutput.includes("\ufeff"), allOutput);
      // The embedded newline must not split the cap onto its own log line.
      assert.ok(
        loggedLines.every((l) => !l.startsWith("forged line")),
        allOutput,
      );
      assert.ok(allOutput.includes("forged cap"), allOutput);
      assert.ok(allOutput.includes("192.0.2.1:7100"), allOutput);
      assert.ok(allOutput.includes("linux"), allOutput);
    } finally {
      console.log = origLog;
    }
  });

  it("handleMeshScan prints the disabled message when discovery is off (#1299)", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };
    try {
      const ctx = {
        startSpinner() {},
        stopSpinner() {},
        client: {
          async call(method: string) {
            assert.equal(method, "meshScan");
            return {
              discovered: [],
              rejections: [],
              discovery_state: "disabled" as const,
              mesh_enabled: false,
            };
          },
        },
      } as unknown as CliContext;

      await handleMeshScan(ctx);

      const allOutput = loggedLines.join("\n");
      assert.ok(allOutput.includes("Mesh is disabled"), allOutput);
      assert.ok(allOutput.includes("mesh.enabled=false"), allOutput);
      assert.ok(
        !allOutput.includes("No active peers discovered on local subnet"),
        allOutput,
      );
    } finally {
      console.log = origLog;
    }
  });

  it("handleMeshStatus prints Mesh: disabled and no bound socket when the server is off (#1299)", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };
    try {
      const ctx = {
        startSpinner() {},
        stopSpinner() {},
        client: {
          async call(method: string) {
            assert.equal(method, "meshStatus");
            return {
              enabled: false,
              alias: "me",
              node_urn: "urn:me",
              active_peer_count: 0,
              pinned_peer_count: 0,
              pending_consent_count: 0,
              server_running: false,
              discovery_running: false,
              discovery_enabled: false,
            };
          },
        },
      } as unknown as CliContext;

      await handleMeshStatus(ctx);

      const allOutput = loggedLines.join("\n");
      assert.ok(allOutput.includes("Mesh:"), allOutput);
      assert.ok(allOutput.includes("disabled"), allOutput);
      assert.ok(allOutput.includes("(unbound)"), allOutput);
      assert.ok(!allOutput.includes("undefined:undefined"), allOutput);
    } finally {
      console.log = origLog;
    }
  });

  it("handleMeshApprove/handleMeshReject sanitize the peer tool_name echo (#1520)", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };
    try {
      const mkCtx = (method: string) =>
        ({
          startSpinner() {},
          stopSpinner() {},
          client: {
            async call(m: string) {
              assert.equal(m, method);
              return {
                tool_consent: {
                  tool_name: `Bash${ESC}]52;c;AAAA\x07${ESC}[2J\u202e\u200b`,
                  originating_node_id: "node-1",
                  risk_tier: "high",
                  command_summary: "",
                  request_id: "req-1",
                },
              };
            },
          },
        }) as unknown as CliContext;

      await handleMeshApprove("node-1", "worker", mkCtx("meshApproveConsent"));
      await handleMeshReject("node-1", mkCtx("meshRejectConsent"));

      const allOutput = loggedLines.join("\n");
      assert.ok(!allOutput.includes(`${ESC}[2J`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}]52`), allOutput);
      assert.ok(!allOutput.includes("\u202e"), allOutput);
      assert.ok(!allOutput.includes("\u200b"), allOutput);
      assert.match(allOutput, /Consent granted/);
      assert.match(allOutput, /Consent denied/);
      assert.ok(allOutput.includes("Bash"), allOutput);
    } finally {
      console.log = origLog;
    }
  });

  it("handleMeshPair sanitizes the JSON fallback outcome (#1011)", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };
    try {
      const ctx = {
        startSpinner() {},
        stopSpinner() {},
        client: {
          async call(method: string) {
            assert.equal(method, "meshPair");
            return {
              status: "failed",
              peer: { alias: `bad\u202e\u200b${ESC}[2Jnode` },
            };
          },
        },
      } as unknown as CliContext;

      await handleMeshPair("192.0.2.50:7100", ctx);

      const allOutput = loggedLines.join("\n");
      assert.ok(allOutput.includes("Pairing outcome:"), allOutput);
      assert.ok(!allOutput.includes("\u202e"), allOutput);
      assert.ok(!allOutput.includes("\u200b"), allOutput);
      assert.ok(!allOutput.includes(`${ESC}[2J`), allOutput);
    } finally {
      console.log = origLog;
    }
  });

  it("findCommand sanitizes hostile unified-search hit fields (#1521)", async () => {
    const loggedLines: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => {
      loggedLines.push(args.map(String).join(" "));
    };
    try {
      const ctx = {
        startSpinner() {},
        stopSpinner() {},
        rl: { prompt() {} },
        client: {
          async call(method: string) {
            assert.equal(method, "unifiedSearch");
            return {
              count: 1,
              results: [
                {
                  kind: "memory",
                  badge: `[MEMORY]${ESC}]52;c;AAAA\x07${ESC}[2J\u202e`,
                  title: `Innocent title${ESC}]52;c;evil\x07${ESC}[31m\u200b forged`,
                  project: `proj${ESC}[2J\u202e`,
                  reference: `ref${ESC}]8;;https://evil.com\x1b\\x${ESC}[2K`,
                  score: 0.5,
                  snippet: `snippet${ESC}]52;c;BBBB\x07${ESC}P1$q"p\x1b\\ text`,
                  freshness_badge: `fresh${ESC}[2J\u200b`,
                  locality: {
                    Remote: {
                      node_urn: "urn:peer",
                      node_alias: `peer${ESC}[2J`,
                      owner_pubkey_hex: "00",
                    },
                  },
                },
              ],
            };
          },
        },
      } as unknown as CliContext;

      await findCommand.execute("query", ctx);

      const allOutput = loggedLines.join("\n");
      assert.ok(!allOutput.includes(`${ESC}]52`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}[2J`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}[31m`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}[2K`), allOutput);
      assert.ok(!allOutput.includes(`${ESC}P`), allOutput);
      assert.ok(!allOutput.includes("\u202e"), allOutput);
      assert.ok(!allOutput.includes("\u200b"), allOutput);
      assert.ok(allOutput.includes("[MEMORY]"), allOutput);
      assert.ok(allOutput.includes("Innocent title"), allOutput);
      assert.ok(allOutput.includes("snippet"), allOutput);
      assert.ok(allOutput.includes("fresh"), allOutput);
    } finally {
      console.log = origLog;
    }
  });
});
