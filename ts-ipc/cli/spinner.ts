/**
 * Single-line stderr activity spinner shared by the CLI entry and the
 * one-shot command runners. Module-level state: the CLI is a single-window
 * process, one spinner at a time.
 */

import { DIM, FG_ORANGE, RESET } from "../colors.js";

const SPINNER_FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
let spinnerInterval: ReturnType<typeof setInterval> | null = null;
let spinnerFrame = 0;
let spinnerMessage = "";

export function startSpinner(msg: string) {
  spinnerMessage = msg;
  spinnerFrame = 0;
  if (spinnerInterval) clearInterval(spinnerInterval);
  spinnerInterval = setInterval(() => {
    const frame = SPINNER_FRAMES[spinnerFrame % SPINNER_FRAMES.length];
    process.stderr.write(
      `\r${FG_ORANGE}${frame}${RESET} ${DIM}${spinnerMessage}${RESET}  `,
    );
    spinnerFrame++;
  }, 80);
}

export function stopSpinner() {
  if (spinnerInterval) {
    clearInterval(spinnerInterval);
    spinnerInterval = null;
    // Clear the spinner line with spaces, then advance to next line
    // so subsequent output doesn't overlap on the same line
    process.stderr.write("\r" + " ".repeat(60) + "\r\n");
  }
}

/** Update the spinner caption; a no-op while no spinner is active. */
export function setSpinnerMessage(msg: string): void {
  if (spinnerInterval) spinnerMessage = msg;
}
