/**
 * The /voice stop-recording wait on the REPL's shared readline interface.
 *
 * Split from voiceCommand.ts so the abort/EOF settle logic — and its
 * regression tests — stay reviewable without a second interface ever
 * touching process.stdin (#1499).
 */

import * as readline from "readline";

/** True once the interface has closed (`rl.closed` is untyped pre-Node 26 types). */
export function isRlClosed(rl: readline.Interface): boolean {
  return (rl as readline.Interface & { closed?: boolean }).closed === true;
}

/**
 * Wait until the operator presses Enter to stop recording.
 *
 * Runs on the REPL's own interface via `rl.question()`: while a question is
 * pending readline suppresses rl's own `line` event, so the stop line is not
 * also submitted as a chat message (the paste handler's 50 ms accumulator
 * would otherwise swallow and submit it), and no second interface ever
 * pauses the shared stdin. Callers gate on the shared pending-question state
 * (see `VoiceCommandDeps.isQuestionPending`): on Node 24 a concurrent
 * question does not throw or queue — it replaces the pending callback, so
 * an ungated caller would silently drop the earlier answer (review B1/B2).
 *
 * The promise also settles on the interface's `close` (stdin EOF during
 * recording) and on `SIGINT`, instead of hanging forever with the recorder
 * still running. SIGINT settles through an `AbortController` passed to
 * `question()`: aborting drops the pending callback so the next typed line
 * reaches the REPL `line` handler again instead of being swallowed by an
 * orphaned question. Aborting an already-fired question is a no-op, and an
 * already-closed interface throws from `question()` before registering
 * anything, which this treats as settled (EOF race).
 */
export function waitForEnterToStop(rl: readline.Interface): Promise<void> {
  return new Promise<void>((resolve) => {
    let settled = false;
    const controller = new AbortController();
    const settle = (): void => {
      if (settled) return;
      settled = true;
      rl.removeListener("close", settle);
      rl.removeListener("SIGINT", settle);
      controller.abort();
      resolve();
    };
    rl.once("close", settle);
    rl.once("SIGINT", settle);
    try {
      rl.question("", { signal: controller.signal }, () => settle());
    } catch {
      settle();
    }
  });
}
