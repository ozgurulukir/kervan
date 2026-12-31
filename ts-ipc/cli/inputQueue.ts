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
    try {
      await handler(input);
      while (this.generation === gen && this.queue.length > 0) {
        const next = this.queue.shift()!;
        await handler(next);
      }
    } finally {
      if (this.generation === gen) {
        this.processing = false;
      }
    }
  }
}
