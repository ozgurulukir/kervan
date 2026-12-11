#!/usr/bin/env node
/**
 * Kervan CLI — Rich terminal interface powered by Rust core engine.
 * Visual style inspired by Kervan TUI.
 */
import * as readline from "readline";
import * as path from "path";
import { startSpinner, stopSpinner } from "./cli/spinner.js";
import {
  createStreamView,
  type PermissionRequestEvent,
} from "./cli/streamView.js";
import { attachPasteHandler } from "./cli/pasteInput.js";
import { runVoiceInput } from "./cli/voiceCommand.js";
import {
  ESC,
  RESET,
  BOLD,
  DIM,
  FG_ORANGE,
  FG_GREEN,
  FG_YELLOW,
  FG_RED,
  FG_WHITE,
  FG_GRAY,
  FG_BRIGHT_WHITE,
} from "./colors.js";
import { startNewDaemon } from "./cli/daemonStartup.js";
import {
  emitJsonFailure,
  executeOneShot,
  ONE_SHOT_TURN_TIMEOUT_MS,
  readAllStdin,
} from "./cli/oneShot.js";
import { completer, registerInlineCompletions } from "./cli/completions.js";
import { printHelp, printVersion, printWelcome } from "./cli/helpText.js";
import { checkUnknownCommand } from "./cli/unknownCommand.js";
import { runDoctor } from "./cli/doctor.js";
import { runSessionsCommand } from "./cli/sessions.js";
import { runStatusCommand } from "./cli/status.js";
import { runTelemetryCommand } from "./cli/telemetryRunner.js";
import { runDiagCommand } from "./cli/diag.js";
import { runModelCommand } from "./cli/modelCmd.js";
import {
  runConfigCommand,
  runEvolutionCommand,
  runHealthCommand,
  runMeshCommand,
  runTrustCommand,
} from "./cli/globalRunners.js";
import { formatPermissionPromptLines } from "./cli/toolFormatting.js";
import { IpcClient } from "./client.js";
import { attachControlChannel } from "./controlChannel.js";
import {
  discoverDaemons,
  selectNewestDaemon,
  resolveFixedSocket as fixedSocketPath,
} from "./daemon.js";
import { printSplash } from "./splash.js";
import {
  allModularCommands,
  CommandRegistry,
  type CliContext,
} from "./cli/index.js";
import { showHistory } from "./cli/showHistory.js";
import { isGlobalCommand } from "./cli/globalCommands.js";
import { runSkillsCommand } from "./skillsCli.js";
import { runCompletionCommand } from "./cli/completion.js";
import { buildCommandTable } from "./cli/commandTable.js";
import { oneShotHelpText, wantsHelp } from "./cli/oneShotCommands.js";
import { applyPendingAttachments } from "./cli/pendingAttachments.js";
import * as fs from "fs";
import { loadConfig, resolveApiKey } from "./config.js";
import { runOnboard } from "./onboard.js";
import { requireCoreBinary, selectCoreBinary } from "./coreBinary.js";
// pdf-parse and mammoth are loaded dynamically for CJS compat; both
// resolved lazily below, so this is not a static-import suppression point.
let pdf: any;
let mammoth: any;

// ═══════════════════════════════════════════════════════════════
// Spinner
// ═══════════════════════════════════════════════════════════════
// ═══════════════════════════════════════════════════════════════
// Daemon discovery
// ═══════════════════════════════════════════════════════════════

/**
 * Check if an API key is available:
 * 1. Environment variables (ANTHROPIC_API_KEY / OPENAI_API_KEY)
 * 2. Profile key or legacy config key in ~/.kervan/config.json
 * Delegates to canonical resolveApiKey in shared config SDK.
 */
function hasApiKey(): boolean {
  return resolveApiKey(loadConfig()) !== null;
}

// ═══════════════════════════════════════════════════════════════
// Daemon launcher
// ═══════════════════════════════════════════════════════════════
// ═══════════════════════════════════════════════════════════════
// Autocomplete
// ═══════════════════════════════════════════════════════════════

// ═══════════════════════════════════════════════════════════════
// Main
// ═══════════════════════════════════════════════════════════════
async function main() {
  const core = selectCoreBinary();

  // Parse CLI flags
  const args = process.argv.slice(2);

  if (args[0] === "mesh" || args[0] === "/mesh") {
    process.exit(await runMeshCommand(args.slice(1)));
  }

  if (args[0] === "trust") {
    process.exit(runTrustCommand(args.slice(1), requireCoreBinary(core)));
  }

  if (args[0] === "init" || args[0] === "onboard") {
    process.exit(await runOnboard(args.slice(1)));
  }

  if (args.includes("-v") || args.includes("--version")) {
    printVersion();
    process.exit(0);
  }

  // #390: a KNOWN one-shot subcommand answers `--help` itself, with its own
  // usage text, and never opens a session. This runs before the dispatch chain
  // so the text cannot depend on daemon state; `skills` and `trust` deliberately
  // return null here because their `--help` is forwarded to the Rust binary,
  // which owns the authoritative usage. The generic top-level help is now a
  // fallback, asked after the whole chain below.
  const ownHelp = oneShotHelpText(args[0]);
  if (ownHelp !== null && wantsHelp(args)) {
    console.log(ownHelp);
    process.exit(0);
  }

  if (args[0] === "config") {
    process.exit(await runConfigCommand(args.slice(1)));
  }

  if (args[0] === "doctor")
    process.exit((await runDoctor(args.includes("--probe"))) ? 0 : 1);
  if (args[0] === "diag") process.exit(await runDiagCommand(args.slice(1)));

  if (args[0] === "health") {
    process.exit(await runHealthCommand(args.slice(1)));
  }

  if (args[0] === "sessions")
    process.exit(await runSessionsCommand(args.slice(1)));
  if (args[0] === "model") process.exit(await runModelCommand(args.slice(1)));
  if (args[0] === "status") process.exit(await runStatusCommand(args.slice(1)));

  if (args[0] === "evolution") {
    process.exit(await runEvolutionCommand(args.slice(1)));
  }
  if (args[0] === "telemetry") {
    process.exit(await runTelemetryCommand(args.slice(1)));
  }
  // #386: `skills` forwards argv directly to the Rust subcommand (local scan, not REPL `/skills`).
  if (args[0] === "skills") {
    process.exit(runSkillsCommand(args.slice(1), requireCoreBinary(core)));
  }

  // `completion` derives from ONE_SHOT_COMMANDS (#392) and stays before the help fallback (#390).
  if (args[0] === "completion")
    process.exit(runCompletionCommand(args.slice(1)));

  // #390: the generic top-level help is the FALLBACK — asked only after every
  // one-shot dispatch above has had the chance to answer its own `--help`.
  // Here is where `kervan --help`, `kervan -h` and `kervan <unknown> --help`
  // land, which is exactly the pre-#390 behaviour for those forms.
  if (args.includes("-h") || args.includes("--help")) {
    printHelp();
    process.exit(0);
  }

  // #370 safety net: a GLOBAL command that fell through the dispatch above
  // would open a session and be refused by the workspace gate — exactly the
  // deadlock this fix removes. Fail loudly instead of silently gating it.
  if (isGlobalCommand(args)) {
    console.error(
      `${FG_RED}Internal error:${RESET} global command '${args[0]}' was not dispatched before the session path.\n` +
        `This is a regression of #370 — global recovery commands must never open a session.`,
    );
    process.exit(2);
  }

  const unknown = checkUnknownCommand(args);
  if (unknown) {
    console.error(unknown.message);
    process.exit(unknown.exitCode);
  }

  let thinkingEnabled = false;
  let thinkingBudget = 10240;
  const vimMode = args.includes("--vim") || process.env.KERVAN_VIM === "1";
  const jsonMode = args.includes("--json");
  // -y/--yes: auto-approve permission asks in one-shot mode. Without it,
  // every permission_request is denied (fail-closed).
  const autoApprove = args.includes("-y") || args.includes("--yes");
  const cliDebugMode = args.includes("--debug");
  let explicitPrompt: string | undefined;
  let sandboxMode: string | undefined;
  const positionalArgs: string[] = [];

  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--think") {
      thinkingEnabled = true;
      if (i + 1 < args.length && /^\d+$/.test(args[i + 1])) {
        thinkingBudget = parseInt(args[i + 1], 10);
        i++;
      }
    } else if (arg.startsWith("--think=")) {
      thinkingEnabled = true;
      const val = arg.split("=")[1];
      if (val && /^\d+$/.test(val)) {
        thinkingBudget = parseInt(val, 10);
      }
    } else if (arg === "-p" || arg === "--prompt") {
      if (i + 1 < args.length) {
        explicitPrompt = args[i + 1];
        i++;
      }
    } else if (arg.startsWith("--prompt=")) {
      explicitPrompt = arg.slice("--prompt=".length);
    } else if (arg === "--sandbox") {
      if (i + 1 < args.length && !args[i + 1].startsWith("-")) {
        sandboxMode = args[i + 1];
        i++;
      } else {
        sandboxMode = "auto";
      }
    } else if (arg.startsWith("--sandbox=")) {
      sandboxMode = arg.split("=")[1];
    } else if (
      arg === "--vim" ||
      arg === "--json" ||
      arg === "--debug" ||
      arg === "-y" ||
      arg === "--yes" ||
      arg === "-h" ||
      arg === "--help" ||
      arg === "-v" ||
      arg === "--version"
    ) {
      // Standalone flag
    } else if (!arg.startsWith("-")) {
      positionalArgs.push(arg);
    }
  }

  if (sandboxMode === "auto") {
    sandboxMode = undefined; // let kervan-core auto-detect (no value = just --sandbox)
  }

  // Check positional prompt (e.g. `kervan "Explain this"`)
  if (!explicitPrompt && positionalArgs.length > 0) {
    explicitPrompt = positionalArgs.join(" ");
  }

  // Check if stdin is piped (e.g. `git diff | kervan "write commit"`)
  const isInputPiped = !process.stdin.isTTY;
  let pipedStdinContent = "";
  let stdinTruncated = false;
  if (isInputPiped) {
    const stdinRead = await readAllStdin();
    pipedStdinContent = stdinRead.text;
    stdinTruncated = stdinRead.truncated;
  }

  const finalPrompt = [pipedStdinContent, explicitPrompt]
    .filter(Boolean)
    .join("\n\n");
  const isOneShot = finalPrompt.trim().length > 0;

  // Check API key
  if (!hasApiKey()) {
    if (jsonMode) {
      emitJsonFailure("No API key found.", "", [], stdinTruncated);
    } else {
      console.error(`${FG_RED}${BOLD}Error:${RESET} No API key found.`);
      console.error(
        `${DIM}Option 1 — wizard:${RESET} kervan init   (interactive provider setup)`,
      );
      console.error(
        `${DIM}Option 2 — env:${RESET} export ANTHROPIC_API_KEY=sk-ant-...`,
      );
      console.error(
        `${DIM}Option 3 — flags:${RESET} kervan init --profile primary --model <model> --api-key <key>`,
      );
    }
    process.exitCode = 1;
    return;
  }

  // Only clear screen and print logo in interactive mode
  if (!isOneShot) {
    process.stdout.write(`${ESC}2J${ESC}H`);
    printSplash();
  }

  // ── Discover existing daemons ──
  const fixed = fixedSocketPath();
  const daemons = discoverDaemons();
  let socketPath: string;
  let isReconnect = false;
  const effectiveCwd = process.cwd();
  const thinkingSettings = thinkingEnabled
    ? { thinking: { mode: "enabled", budget_tokens: thinkingBudget } }
    : {};
  // One object reused by both connections: the control channel only joins
  // the main connection's session if cwd + shared_session_id match exactly.
  const initParams = {
    cwd: effectiveCwd,
    settings: { ...thinkingSettings },
    protocol_version: "1",
    shared_session_id: "default",
  };

  // 1. Try fixed socket first
  if (fixed && fs.existsSync(fixed)) {
    socketPath = fixed;
    isReconnect = true;
    if (!isOneShot)
      console.log(`${DIM}Connecting to daemon via fixed socket...${RESET}`);
  } else if (daemons.length > 0) {
    // 2. Fallback: connect to the most recently started discovered daemon
    const daemon = selectNewestDaemon(daemons) ?? daemons[0];
    socketPath = daemon.socket;
    isReconnect = true;
    if (!isOneShot)
      console.log(`${DIM}Connecting to daemon pid=${daemon.pid}...${RESET}`);
  } else {
    // 3. No existing daemon found — start a new one
    socketPath = await startNewDaemon(requireCoreBinary(core), sandboxMode);
  }

  // Connect IPC. Interactive mode keeps the client's short default so a
  // silent daemon is noticed quickly; only a one-shot turn gets the generous
  // per-call ceiling (see ONE_SHOT_TURN_TIMEOUT_MS).
  const client = new IpcClient({
    requestTimeoutMs: isOneShot ? ONE_SHOT_TURN_TIMEOUT_MS : undefined,
  });
  if (!isOneShot) {
    startSpinner("Connecting to engine (loading MCP servers)...");
  }
  try {
    await client.connect(socketPath);
  } catch (error) {
    if (isReconnect && fixed && socketPath === fixed) {
      if (!isOneShot) {
        stopSpinner();
        console.log(
          `${DIM}Daemon socket is stale; starting a new daemon...${RESET}`,
        );
      }
      socketPath = await startNewDaemon(requireCoreBinary(core), sandboxMode);
      if (!isOneShot)
        startSpinner("Connecting to engine (loading MCP servers)...");
      await client.connect(socketPath);
    } else {
      throw error;
    }
  }

  // Abort/permission responses must not queue behind an in-flight turn on
  // the serial main connection — deliver them via the control channel.
  const control = await attachControlChannel({
    socketPath,
    initParams,
    fallbackClient: client,
  });

  // If one-shot prompt, execute and exit immediately
  if (isOneShot) {
    await executeOneShot(
      client,
      initParams,
      control,
      finalPrompt,
      jsonMode,
      autoApprove,
      stdinTruncated,
    );
    return;
  }

  // Initialize
  const initResult = await client.request<{
    capabilities: Record<string, unknown>;
    session_id: string;
    reconnected?: boolean;
    message_count?: number;
    shared?: boolean;
  }>("initialize", initParams);

  stopSpinner();

  if (initResult.reconnected) {
    console.log(
      `\n${FG_GREEN}${BOLD}Reconnected${RESET} ${DIM}to session ${initResult.session_id} (${initResult.message_count} messages in history)${RESET}\n`,
    );
  }
  const activeModel =
    process.env.ANTHROPIC_MODEL ||
    (() => {
      try {
        const cfg = loadConfig();
        // Prefer the active model profile (matches core's resolve order), then legacy fields.
        const profileName = cfg.primary_profile ?? "primary";
        const profileModel = cfg.model_profiles?.[profileName]?.model;
        return profileModel || cfg.model || "claude-sonnet-4-20250514";
      } catch {
        return "claude-sonnet-4-20250514";
      }
    })();
  printWelcome(initResult.session_id, activeModel, effectiveCwd);

  // ── Auto-register project and prompt for description if new ──
  try {
    const projCheck = await client.request("projectsList");
    const existing = projCheck.projects.find((p) => p.cwd === effectiveCwd);
    if (!existing) {
      const defaultDesc = path.basename(effectiveCwd);
      const descRl = readline.createInterface({
        input: process.stdin,
        output: process.stdout,
      });
      const desc = await new Promise<string>((resolve) => {
        descRl.question(
          `${FG_ORANGE}Project description${RESET} ${DIM}[${defaultDesc}]${RESET}: `,
          (answer) => {
            descRl.close();
            resolve(answer.trim() || defaultDesc);
          },
        );
      });
      await client.request("projectsNew", {
        cwd: effectiveCwd,
        description: desc,
      });
      console.log(`${DIM}  Registered project: ${desc}${RESET}\n`);
    }
  } catch {
    /* ignore registration errors */
  }

  // ── Auto-display recent history (last 5 messages) if session has history ──
  await showHistory(client, 5);

  // ── Stream event handling (state lives in cli/streamView.ts, #961) ──
  // ── Pending attachments from /doc command ──
  let pendingAttachments: Array<Record<string, unknown>> = [];

  // ── Permission prompts ──
  // Reuse the main REPL readline instead of creating a second interface: two
  // terminal-mode readlines on the same stdin echo every keypress twice and
  // leak the answer into the REPL's line buffer (submitted as a chat
  // message). While a question is pending, readline suppresses rl's own
  // 'line' event; a concurrent request queues until the current one is
  // answered.
  let permissionPromptActive = false;
  const permissionQueue: PermissionRequestEvent[] = [];
  const showPermissionPrompt = (pr: PermissionRequestEvent) => {
    permissionPromptActive = true;
    const { headerLine, optionsLine, safeToolName } =
      formatPermissionPromptLines(pr.tool_name, pr.input);

    console.log(headerLine);
    console.log(optionsLine);
    rl.question(`  ${FG_ORANGE}> ${RESET}`, async (answer: string) => {
      permissionPromptActive = false;
      let decision: string;
      let rule: string | undefined;
      switch (answer.trim().toLowerCase()) {
        case "y":
          decision = "allow";
          break;
        case "a":
          decision = "allow_always";
          rule = pr.tool_name;
          break;
        case "n":
        default:
          decision = "deny";
          break;
      }
      console.log(`  ${DIM}→ ${decision}${RESET}`);
      try {
        await control.request("permissionResponse", {
          tool_use_id: pr.tool_use_id,
          decision,
          rule,
        });
      } catch (err) {
        console.error(
          `${FG_RED}Failed to send permission response: ${err}${RESET}`,
        );
      }
      if (decision !== "deny") {
        startSpinner(`Running ${safeToolName}...`);
      }
      const next = permissionQueue.shift();
      if (next) showPermissionPrompt(next);
    });
  };

  const streamView = createStreamView({
    sink: {
      write: (s) => process.stdout.write(s),
      log: (s = "") => console.log(s),
    },
    debugMode: cliDebugMode,
    onPermissionRequest: (pr) => {
      if (permissionPromptActive) {
        permissionQueue.push(pr);
      } else {
        showPermissionPrompt(pr);
      }
    },
    reprompt: () => rl.prompt(),
  });

  client.onNotification("stream/event", (params: unknown) => {
    streamView.handleEvent(params);
  });

  // ── REPL ──
  if (vimMode) {
    // Node 22+ supports vi mode via this env var
    process.env.NODE_READLINE_VI_MODE = "1";
  }
  const rl = readline.createInterface({
    input: process.stdin,
    output: process.stdout,
    prompt: `${FG_ORANGE}❯${RESET} `,
    completer,
    terminal: true,
  });

  // Ctrl+C handling: abort current task if busy, otherwise show hint
  let ctrlCCount = 0;
  // Track whether we are inside handleLine to allow SIGINT to break out
  rl.on("SIGINT", async () => {
    if (streamView.queryStartTime > 0) {
      // Task in progress — reset ALL state immediately, fire-and-forget abort
      streamView.stopTurnStream();
      // Clear any partial streaming output on the current line
      readline.clearLine(process.stdout, 0);
      process.stdout.write("\r");
      console.log(`${FG_YELLOW}⚠ Aborted${RESET}\n`);
      // Fire-and-forget; the control channel answers mid-turn.
      control.request("abort").catch(() => {});
      // Reset state immediately — don't wait for daemon's result event
      streamView.resetTurnState();
      processingInput = false;
      ctrlCCount = 0;
      rl.prompt();
    } else {
      ctrlCCount++;
      if (ctrlCCount >= 2) {
        console.log(`\n${DIM}Disconnected (daemon stays running).${RESET}`);
        await control.close().catch(() => {});
        await client.disconnect();
        process.exit(0);
      }
      console.log(`\n${DIM}Press Ctrl+C again to quit, or type /quit${RESET}`);
      rl.prompt();
      setTimeout(() => {
        ctrlCCount = 0;
      }, 2000);
    }
  });

  rl.prompt();

  let processingInput = false;
  const inputQueue: string[] = [];

  async function handleInput(input: string) {
    if (processingInput) {
      inputQueue.push(input);
      console.log(
        `\n${FG_YELLOW}⏳ Queued (turn in flight):${RESET} ${input.slice(0, 60)}${input.length > 60 ? "…" : ""}`,
      );
      return;
    }
    processingInput = true;
    try {
      await handleLine(input);
      while (inputQueue.length > 0) {
        const next = inputQueue.shift()!;
        await handleLine(next);
      }
    } finally {
      processingInput = false;
    }
  }

  // Paste detection: accumulate lines arriving within 50ms into a single
  // input (accumulation state lives in the module).
  attachPasteHandler(rl, handleInput);

  const modularRegistry = new CommandRegistry();
  for (const cmd of allModularCommands) {
    modularRegistry.registerCommand(cmd);
  }

  async function handleLine(input: string) {
    const trimmed = input.trim();
    const spaceIdx = trimmed.indexOf(" ");
    const cmd = spaceIdx === -1 ? trimmed : trimmed.slice(0, spaceIdx);
    const cmdArgs = spaceIdx === -1 ? "" : trimmed.slice(spaceIdx + 1);

    const cliCtx: CliContext = {
      client,
      control,
      socketPath,
      rl,
      sessionId: initResult.session_id,
      get thinkingEnabled() {
        return thinkingEnabled;
      },
      set thinkingEnabled(v: boolean | undefined) {
        thinkingEnabled = !!v;
      },
      get thinkingBudget() {
        return thinkingBudget;
      },
      get debugMode() {
        return streamView.debugMode;
      },
      set debugMode(v: boolean | undefined) {
        streamView.debugMode = !!v;
      },
      resetDebugState: () => {
        streamView.resetDebugState();
      },
      get isStreaming() {
        return streamView.isStreaming;
      },
      set isStreaming(v: boolean) {
        streamView.isStreaming = v;
      },
      get currentText() {
        return streamView.currentText;
      },
      set currentText(v: string) {
        streamView.currentText = v;
      },
      get toolCount() {
        return streamView.toolCount;
      },
      set toolCount(v: number) {
        streamView.toolCount = v;
      },
      get queryStartTime() {
        return streamView.queryStartTime;
      },
      set queryStartTime(v: number) {
        streamView.queryStartTime = v;
      },
      startSpinner,
      stopSpinner,
      stageAttachment: (attachment: Record<string, unknown>) => {
        pendingAttachments.push(attachment);
      },
      printPrompt: () => rl.prompt(),
    };

    if (await modularRegistry.execute(input, cliCtx)) {
      return;
    }

    const cmd_voice = async (): Promise<void> => {
      await runVoiceInput({
        client,
        prompt: () => rl.prompt(),
        beginTurn: () => {
          streamView.beginTurn();
          startSpinner("Thinking...");
        },
        markSubmit: () => {
          streamView.markSubmit();
        },
        takePendingAttachments: () => {
          const pending = pendingAttachments;
          pendingAttachments = [];
          return pending;
        },
      });
    };

    const cmd_help = async (): Promise<void> => {
      console.log(`\n${FG_ORANGE}${BOLD}Commands${RESET}\n`);
      const rows = commands.filter((e) => e.section && e.help);
      const width = Math.max(
        ...rows.map((e) => (e.label ?? e.names[0] ?? "").length),
      );
      let lastSection = "";
      for (const entry of rows) {
        if (entry.section !== lastSection) {
          lastSection = entry.section!;
          console.log(`\n  ${FG_GRAY}── ${lastSection} ──${RESET}`);
        }
        const label = (entry.label ?? entry.names[0] ?? "").padEnd(width);
        console.log(
          `  ${FG_WHITE}${label}${RESET}  ${DIM}${entry.help}${RESET}`,
        );
      }
      console.log();
      rl.prompt();
      return;
    };

    // /help rows AND the inline fallback dispatch both read this table;
    // the modular registry is consulted first (contract in
    // cli/commandTable.ts). Display-only rows keep their #289 guarantee.
    const commands = buildCommandTable({
      voice: cmd_voice,
      help: cmd_help,
    });

    registerInlineCompletions(commands.flatMap((e) => e.names));

    for (const entry of commands) {
      if (!entry.handler) continue;
      if (entry.names.includes(cmd)) {
        await entry.handler(cmdArgs);
        return;
      }
    }

    // Auto-detect drag-drop image files (terminal pastes quoted path like '/path/to/img.png')
    const dragDropMatch = input.match(
      /^['"]?(\/[^\s'"]+\.(png|jpg|jpeg|gif|webp))['"]?\s*$/i,
    );
    const isDragDrop =
      dragDropMatch !== null && fs.existsSync(dragDropMatch[1]);

    // Unknown slash-commands still go to the model (they may be valid in
    // other clients), but say so instead of silently dispatching. A pasted
    // absolute file path only looks like a slash command — it is one.
    if (cmd.startsWith("/") && cmd.length > 1 && !isDragDrop) {
      console.log(
        `${FG_YELLOW}⚠ Unknown command: ${cmd}${RESET} ${DIM}— sending as a message${RESET}`,
      );
    }

    if (isDragDrop) {
      input = `@${dragDropMatch![1]}`;
    }

    // Display user message
    console.log(`\n${FG_BRIGHT_WHITE}${BOLD}You${RESET} ${input}`);

    // Reset state
    streamView.beginTurn();

    startSpinner("Thinking...");

    // Check for @file references and convert to attachments
    let submitPayload: Record<string, unknown> = { prompt: input };
    const atFileRegex = /@(\S+\.(png|jpg|jpeg|gif|webp|pdf|docx|doc))/gi;
    const atMatches = input.match(atFileRegex);
    if (atMatches) {
      const attachments: Array<Record<string, unknown>> = [];
      let textPart = input;
      for (const match of atMatches) {
        const filePath = match.slice(1); // remove @
        const absPath = path.resolve(process.cwd(), filePath);
        const ext = path.extname(filePath).toLowerCase().slice(1);
        try {
          const fileData = fs.readFileSync(absPath);
          if (["png", "jpg", "jpeg", "gif", "webp"].includes(ext)) {
            // Image attachment
            const mediaType = ext === "jpg" ? "image/jpeg" : `image/${ext}`;
            attachments.push({
              type: "image",
              source: {
                type: "base64",
                media_type: mediaType,
                data: fileData.toString("base64"),
              },
            });
          } else if (ext === "pdf") {
            // PDF — Route A: extract text for prompt; Route B: also send as document block
            try {
              if (!pdf) {
                const pdfModule = await import("pdf-parse");
                pdf =
                  (pdfModule as { default?: typeof pdfModule }).default ??
                  pdfModule;
              }
              const pdfData = await pdf(fileData);
              const pdfText = pdfData.text || "";
              if (pdfText.trim()) {
                const maxChars = 100_000;
                const truncated =
                  pdfText.length > maxChars
                    ? pdfText.slice(0, maxChars) +
                      `\n\n[... document truncated, ${pdfText.length} chars total]`
                    : pdfText;
                // Prepend extracted text to the prompt
                textPart = `[File: ${filePath} (${pdfData.numpages} pages)]\n\n${truncated}\n\n---\n${textPart}`;
              } else {
                // Text extraction failed, fall back to document block
                attachments.push({
                  type: "document",
                  source: {
                    type: "base64",
                    media_type: "application/pdf",
                    data: fileData.toString("base64"),
                  },
                });
              }
            } catch {
              // pdf-parse failed, fall back to document block
              attachments.push({
                type: "document",
                source: {
                  type: "base64",
                  media_type: "application/pdf",
                  data: fileData.toString("base64"),
                },
              });
            }
          } else if (ext === "docx") {
            // DOCX — Route A: extract text via mammoth
            try {
              if (!mammoth) {
                mammoth = (await import("mammoth")).default;
              }
              const result = await mammoth.extractRawText({ buffer: fileData });
              const docText = result.value || "";
              if (docText.trim()) {
                const maxChars = 100_000;
                const truncated =
                  docText.length > maxChars
                    ? docText.slice(0, maxChars) +
                      `\n\n[... document truncated, ${docText.length} chars total]`
                    : docText;
                textPart = `[File: ${filePath}]\n\n${truncated}\n\n---\n${textPart}`;
              } else {
                console.log(
                  `${FG_YELLOW}Warning: DOCX file is empty or text extraction failed${RESET}`,
                );
              }
            } catch (e: any) {
              console.log(
                `${FG_YELLOW}Warning: Failed to extract DOCX text: ${e.message}${RESET}`,
              );
            }
          } else if (ext === "doc") {
            console.log(
              `${FG_YELLOW}Warning: .doc format not supported, please convert to .docx${RESET}`,
            );
          }
          textPart = textPart.replace(match, "").trim();
        } catch {
          console.log(
            `${FG_YELLOW}Warning: Could not read ${filePath}${RESET}`,
          );
        }
      }
      if (attachments.length > 0) {
        submitPayload = {
          prompt: textPart || "Please analyze this file",
          attachments,
        };
        console.log(`${DIM}  📎 ${attachments.length} attachment(s)${RESET}`);
      } else if (textPart !== input) {
        // Text was extracted from documents and prepended to prompt
        submitPayload = { prompt: textPart };
        console.log(`${DIM}  📄 Document text extracted${RESET}`);
      }
    }

    try {
      if (pendingAttachments.length > 0) {
        submitPayload = applyPendingAttachments(
          submitPayload,
          pendingAttachments,
        );
        console.log(
          `${DIM}  📎 Including ${pendingAttachments.length} pending attachment(s) from /doc${RESET}`,
        );
        pendingAttachments = [];
      }
      streamView.markSubmit();
      await client.request(
        "submitMessage",
        submitPayload,
        ONE_SHOT_TURN_TIMEOUT_MS,
      );
    } catch (err) {
      streamView.stopTurnStream();
      console.error(`${FG_RED}Request failed: ${err}${RESET}`);
    }
    rl.prompt();
  }

  rl.on("close", async () => {
    streamView.stopTurnStream();
    console.log(`\n${DIM}Disconnected (daemon stays running).${RESET}`);
    await control.close().catch(() => {});
    await client.disconnect();
    process.exitCode = 0;
  });
}

main().catch((err) => {
  stopSpinner();
  if (process.argv.includes("--json")) {
    emitJsonFailure(err instanceof Error ? err.message : String(err));
  } else {
    console.error(`${FG_RED}${BOLD}Fatal:${RESET} ${err.message}`);
  }
  process.exitCode = 1;
});
