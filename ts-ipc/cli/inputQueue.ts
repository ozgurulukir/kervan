/**
 * REPL input queue for the interactive CLI.
 *
 * While a turn is in flight, further lines are queued and drained in
 * submission order after the current handler returns. A SIGINT abort
 * discards the queue (`discardQueued`) so stale inputs never run
 * after the aborted turn or race a post-abort submission (#1510).
 *
 * The drain loop captures the generation it started in: a SIGINT
 * bumps the generation, so the aborted turn's loop stops draining
 * and its `finally` cannot clear the processing flag a post-abort
 * input now owns.
 *
 * A handler that throws must not strand the queue behind it: the
 * drain continues in submission order and the first error is
 * rethrown to the caller only once the queue is empty (or the
 * generation changed), so a later submission can never jump ahead
 * of inputs the user already typed.
 */
export class InputQueue {
  private queue: string[] = [];
  private processing = false;
  private generation = 0;

  get length(): number {
    return this.queue.length;
  }

  get isProcessing(): boolean {
    return this.processing;
  }

  /** Drop every queued input and free the prompt; returns the drop count. */
  discardQueued(): number {
    const discarded = this.queue.length;
    this.queue = [];
    this.processing = false;
    this.generation++;
    return discarded;
  }

  async submit(
    input: string,
    handler: (input: string) => Promise<void>,
    onQueued?: (input: string) => void,
  ): Promise<void> {
    if (this.processing) {
      this.queue.push(input);
      onQueued?.(input);
      return;
    }
    this.processing = true;
    const gen = this.generation;
    let firstError: unknown;
    let hasError = false;
    try {
      try {
        await handler(input);
      } catch (err) {
        firstError = err;
        hasError = true;
      }
      // Drain even after a throw: stranding queued inputs here would
      // let the next submission run ahead of inputs already typed.
      // A SIGINT discards them and bumps the generation instead.
      while (this.generation === gen && this.queue.length > 0) {
        const next = this.queue.shift()!;
        try {
          await handler(next);
        } catch (err) {
          if (!hasError) {
            firstError = err;
            hasError = true;
          }
        }
      }
    } finally {
      if (this.generation === gen) {
        this.processing = false;
      }
    }
    if (hasError) {
      throw firstError;
    }
  }
}
