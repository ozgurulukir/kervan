/**
 * The `/voice` REPL command: records audio via arecord (Enter stops), then
 * transcribes with whisper-cli and submits the transcript as a chat message.
 * Turn/debug state is reached through the injected seams so the REPL loop
 * keeps owning its locals.
 */

import * as readline from "readline";
import * as path from "path";
import * as fs from "fs";
import * as os from "os";
import { execFileSync } from "child_process";
import type { IpcClient } from "../client.js";
import {
  BOLD,
  DIM,
  FG_BRIGHT_WHITE,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_YELLOW,
  RESET,
} from "../colors.js";
import { startVoiceRecorder } from "./voiceRecorder.js";
import { resolveWhisperModel } from "../voiceModel.js";
import { startSpinner, stopSpinner } from "./spinner.js";
import { applyPendingAttachments } from "./pendingAttachments.js";
import { ONE_SHOT_TURN_TIMEOUT_MS } from "./oneShot.js";

/**
 * Create the recording target inside a fresh owner-only (0700) temp
 * directory and pre-create it empty with mode 0600 (#1516).
 *
 * The old `kervan-voice-${Date.now()}.wav` directly in `os.tmpdir()` was
 * predictable to the millisecond, so a local attacker on a shared /tmp
 * could pre-plant a symlink there pointing at a victim file (e.g.
 * `~/.kervan/config.json`) and the recorder's `O_CREAT|O_TRUNC` open
 * would follow it and clobber the target. `mkdtempSync` generates an
 * unguessable 0700 directory (mode 0700 regardless of umask) that other
 * users cannot traverse; inside it the leaf name is fixed and
 * unguessable-by-containment, and `O_EXCL|O_NOFOLLOW` refuses any leaf
 * planted there. Pre-creating the empty file means the recorder opens an
 * existing owner-only regular file inside the private dir instead of
 * creating one at a predictable public path.
 */
export function createPrivateVoiceWavPath(tmpRoot: string = os.tmpdir()): {
  wavPath: string;
  dir: string;
} {
  const dir = fs.mkdtempSync(path.join(tmpRoot, "kervan-voice-"));
  const wavPath = path.join(dir, "recording.wav");
  const flags =
    fs.constants.O_WRONLY |
    fs.constants.O_CREAT |
    fs.constants.O_EXCL |
    (fs.constants.O_NOFOLLOW ?? 0);
  const fd = fs.openSync(wavPath, flags, 0o600);
  fs.closeSync(fd);
  return { wavPath, dir };
}

/** State seams the /voice handler shares with the REPL loop. */
export interface VoiceCommandDeps {
  client: IpcClient;
  /** Re-prompt the REPL (rl.prompt()). */
  prompt(): void;
  /** Reset render state and arm the spinner for a new turn. */
  beginTurn(): void;
  /// Failed-submit teardown (#1509): stop the spinner/stream and idle
  /// the turn a rejected `submitMessage` left armed. Required: an
  /// omitted seam dropped the pre-#1509 `stopSpinner()` fallback and
  /// left the spinner running on a rejected voice submission.
  failTurn: () => void;
  /** First-query debug instrumentation (submit timestamp). */
  markSubmit(): void;
  /** Return the staged /doc attachments and clear the stage. */
  takePendingAttachments(): Array<Record<string, unknown>>;
}

/**
 * Submit a voice transcript as an interactive turn.
 *
 * The turn ceiling is passed explicitly: `IpcClient.request` otherwise applies
 * its 30 s default, so any voice turn that runs longer than 30 s rejects with a
 * bogus timeout *while chunks keep streaming* — the same defect #671 fixed for
 * the typed REPL submit sites.
 */
export async function submitVoiceTurn(
  client: IpcClient,
  payload: Record<string, unknown>,
): Promise<void> {
  await client.request("submitMessage", payload, ONE_SHOT_TURN_TIMEOUT_MS);
}

export async function runVoiceInput(deps: VoiceCommandDeps): Promise<void> {
  const { client } = deps;
  // Voice input: record audio via arecord, transcribe via whisper-cli
  const whisperBin = process.env.WHISPER_CLI || "whisper-cli";
  // State root, with a read-only fallback to the pre-#705 real-home model and
  // WHISPER_MODEL still winning (#705).
  const whisperModel = resolveWhisperModel();

  // No override and no resolvable state root or home: there is no location to
  // name, and a cwd-relative one is the invention #669 deleted. Refuse instead.
  if (whisperModel === null) {
    console.log(`\n${FG_YELLOW}No whisper model location resolves.${RESET}`);
    console.log(
      `${DIM}Set WHISPER_MODEL to your model path, or set KERVAN_HOME/HOME so the state root resolves.${RESET}\n`,
    );
    deps.prompt();
    return;
  }

  // Check if whisper-cli is available
  try {
    execFileSync("which", [whisperBin], {
      stdio: "ignore",
    });
  } catch {
    console.log(`\n${FG_YELLOW}whisper-cli not found.${RESET}`);
    console.log(
      `${DIM}Install whisper.cpp and ensure 'whisper-cli' is in PATH.${RESET}`,
    );
    console.log(`${DIM}Or set WHISPER_CLI env var to the binary path.${RESET}`);
    console.log(`${DIM}Model path: ${whisperModel}${RESET}`);
    console.log(`${DIM}  Set WHISPER_MODEL env var to override.${RESET}\n`);
    deps.prompt();
    return;
  }

  // Check if model file exists
  if (!fs.existsSync(whisperModel)) {
    console.log(
      `\n${FG_YELLOW}Whisper model not found at: ${whisperModel}${RESET}`,
    );
    console.log(`${DIM}Download a model:${RESET}`);
    console.log(`${DIM}  mkdir -p ${path.dirname(whisperModel)}${RESET}`);
    console.log(`${DIM}  curl -L -o ${whisperModel} \\${RESET}`);
    console.log(
      `${DIM}    https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin${RESET}`,
    );
    console.log(
      `${DIM}Or set WHISPER_MODEL env var to your model path.${RESET}\n`,
    );
    deps.prompt();
    return;
  }

  // #1516: owner-only temp dir + pre-created 0600 file, never a
  // predictable name directly in the shared temp root (symlink clobber).
  let voiceTmp: { wavPath: string; dir: string };
  try {
    voiceTmp = createPrivateVoiceWavPath();
  } catch (err) {
    console.log(
      `\n${FG_RED}Cannot create a private voice recording file: ${err}${RESET}\n`,
    );
    deps.prompt();
    return;
  }
  const tmpWav = voiceTmp.wavPath;
  const tmpDir = voiceTmp.dir;

  console.log(
    `\n${FG_ORANGE}${BOLD}🎤 Recording...${RESET} ${DIM}Press Enter to stop.${RESET}`,
  );

  // Start recording with arecord (Linux) or sox/rec (fallback). A recorder
  // that spawns then exits immediately (no device) is handled by the helper.
  const recorderProc = await startVoiceRecorder(tmpWav);

  if (!recorderProc) {
    console.log(
      `${FG_RED}No audio recorder found. Install arecord (alsa-utils) or sox.${RESET}\n`,
    );
    try {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    } catch {}
    deps.prompt();
    return;
  }
  const recProc = recorderProc;

  // Wait for Enter to stop recording
  await new Promise<void>((resolve) => {
    const stopRl = readline.createInterface({
      input: process.stdin,
      output: process.stdout,
    });
    stopRl.once("line", () => {
      stopRl.close();
      recProc.kill("SIGTERM");
      resolve();
    });
  });

  // Wait for process to exit
  await new Promise<void>((resolve) => {
    recProc.on("close", () => resolve());
    setTimeout(() => {
      recProc.kill("SIGKILL");
      resolve();
    }, 2000);
  });

  if (!fs.existsSync(tmpWav) || fs.statSync(tmpWav).size < 100) {
    console.log(`${FG_YELLOW}Recording too short or failed.${RESET}\n`);
    try {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    } catch {}
    deps.prompt();
    return;
  }

  // Transcribe with whisper-cli
  startSpinner("Transcribing...");
  try {
    const result = execFileSync(
      whisperBin,
      [
        "-m",
        whisperModel,
        "-f",
        tmpWav,
        "-l",
        "auto",
        "--no-timestamps",
        "-otxt",
      ],
      {
        encoding: "utf-8",
        timeout: 30000,
        stdio: ["ignore", "pipe", "ignore"],
      },
    ).trim();

    stopSpinner();

    // Also check for .txt output file (whisper-cli sometimes writes to file)
    let transcript = result;
    const txtFile = tmpWav + ".txt";
    if ((!transcript || transcript.length < 2) && fs.existsSync(txtFile)) {
      transcript = fs.readFileSync(txtFile, "utf-8").trim();
      try {
        fs.unlinkSync(txtFile);
      } catch {}
    }

    if (!transcript || transcript.length < 2) {
      console.log(`${FG_YELLOW}Could not transcribe audio.${RESET}\n`);
    } else {
      console.log(`${FG_GREEN}📝 ${transcript}${RESET}\n`);

      // Submit the transcribed text as a message
      console.log(`${FG_BRIGHT_WHITE}${BOLD}You${RESET} ${transcript}`);
      deps.beginTurn();
      // Debug: record submit time
      deps.markSubmit();
      try {
        // Voice submissions honor staged /doc attachments too.
        const pending = deps.takePendingAttachments();
        const voicePayload = applyPendingAttachments(
          { prompt: transcript },
          pending,
        );
        if (pending.length > 0) {
          console.log(
            `${DIM}  📎 Including ${pending.length} pending attachment(s) from /doc${RESET}`,
          );
        }
        await submitVoiceTurn(client, voicePayload);
      } catch (err) {
        // #1509: the RPC rejected but beginTurn already armed the turn
        // clock — idle it (stopTurnStream alone leaves queryStartTime > 0,
        // so Ctrl+C would abort a turn that never ran and a late result
        // would render a stats footer).
        deps.failTurn();
        console.error(`${FG_RED}Request failed: ${err}${RESET}`);
      }
    }
  } catch (err) {
    stopSpinner();
    console.error(`${FG_RED}Transcription failed: ${err}${RESET}`);
  }

  // Cleanup the whole private dir (wav + whisper's .txt sidecar).
  try {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  } catch {}

  deps.prompt();
  return;
}
