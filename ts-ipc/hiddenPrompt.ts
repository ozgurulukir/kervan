/**
 * Hidden (echo-disabled) secret prompt for `kervan init`, split out of
 * `onboard.ts` so that file stays inside its length cap and the EOF handling
 * is hermetic-testable (#1330).
 */
import * as readline from "node:readline";

export class OnboardEofError extends Error {
  constructor(message = "Input closed (EOF) while waiting for an answer") {
    super(message);
    this.name = "OnboardEofError";
  }
}

/** Injectable streams so hermetic tests can drive the prompt. */
export interface HiddenPromptIo {
  input: NodeJS.ReadableStream;
  output: NodeJS.WritableStream;
}

type HiddenStdin = NodeJS.ReadableStream & {
  isTTY?: boolean;
  isRaw?: boolean;
  setRawMode?: (mode: boolean) => void;
  readableEnded?: boolean;
  destroyed?: boolean;
};

interface Keypress {
  name?: string;
  sequence?: string;
  ctrl?: boolean;
}

/**
 * Prompt for a secret with echo disabled (raw-mode keypress capture).
 *
 * EOF before an answer rejects with {@link OnboardEofError} — matching
 * `question()`'s contract (#1318/#1330): a piped-close during the key prompt
 * must fail loudly and restore raw mode instead of hanging forever. An
 * already-ended stream never re-emits `end`, so that case is checked
 * synchronously first.
 */
export function hiddenQuestion(
  prompt: string,
  io: HiddenPromptIo = { input: process.stdin, output: process.stdout },
): Promise<string> {
  return new Promise((resolve, reject) => {
    const stdin = io.input as HiddenStdin;
    io.output.write(`${prompt}: `);
    if (stdin.readableEnded || stdin.destroyed) {
      reject(new OnboardEofError());
      return;
    }
    if (!stdin.isTTY || typeof stdin.setRawMode !== "function") {
      // Non-TTY fallback: read one line (no raw mode to mask input with).
      const rl = readline.createInterface({ input: stdin });
      let settled = false;
      const finish = (fn: () => void) => {
        if (settled) return;
        settled = true;
        stdin.removeListener("end", onEof);
        stdin.removeListener("close", onEof);
        stdin.removeListener("error", onEof);
        rl.removeListener("close", onEof);
        rl.removeListener("error", onEof);
        rl.close();
        fn();
      };
      const onEof = () => finish(() => reject(new OnboardEofError()));
      stdin.once("end", onEof);
      stdin.once("error", onEof);
      // A destroyed pipe (SIGPIPE / process.stdin.destroy()) emits close
      // without end; readline does not always close on its own then (#1330
      // review F2).
      stdin.once("close", onEof);
      rl.once("close", onEof);
      // readline forwards input errors onto itself; without a listener there
      // it throws an uncaught exception before the input listener runs.
      rl.once("error", onEof);
      rl.once("line", (line: string) => finish(() => resolve(line.trim())));
      return;
    }
    const wasRaw = stdin.isRaw;
    stdin.setRawMode(true);
    stdin.resume();
    let input = "";
    let settled = false;
    function cleanup(): void {
      try {
        stdin.setRawMode?.(wasRaw ?? false);
      } catch {
        // A destroyed TTY handle throws from setRawMode; nothing to restore.
      }
      stdin.pause();
      stdin.removeListener("keypress", onKeypress);
      stdin.removeListener("end", onEof);
      stdin.removeListener("close", onEof);
      stdin.removeListener("error", onEof);
    }
    const onEof = () => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(new OnboardEofError());
    };
    const onKeypress = (_: unknown, key: Keypress) => {
      if (key?.ctrl && key.name === "c") {
        cleanup();
        io.output.write("\n");
        process.exit(130);
      } else if (key?.ctrl && key.name === "d") {
        // Ctrl-D is the interactive EOF in raw mode: a terminal never sends
        // end/close for it, only this keypress (#1330 review F1).
        settled = true;
        cleanup();
        io.output.write("\n");
        reject(new OnboardEofError());
      } else if (key?.name === "return" || key?.name === "enter") {
        settled = true;
        cleanup();
        io.output.write("\n");
        resolve(input);
      } else if (key?.name === "backspace") {
        input = input.slice(0, -1);
      } else if (
        key?.sequence &&
        key.sequence.length === 1 &&
        key.sequence >= " "
      ) {
        input += key.sequence;
      }
    };
    readline.emitKeypressEvents(stdin);
    stdin.on("keypress", onKeypress);
    stdin.once("end", onEof);
    stdin.once("close", onEof);
    stdin.once("error", onEof);
  });
}
