import type { NotificationHandler } from "./protocol/types.js";
import { createLogger } from "./logger.js";

const logger = createLogger("ipc-client");

/**
 * Per-method notification queues (#677/#678) with self-retiring tails (#1191).
 * A stalled handler keeps one tail per method; it never accumulates a promise
 * (and a reference to its params) per incoming frame.
 */
export class NotificationDispatch {
  private readonly handlers = new Map<string, NotificationHandler[]>();
  private readonly queues = new Map<string, Promise<void>>();

  on(method: string, handler: NotificationHandler): () => void {
    const current = this.handlers.get(method) ?? [];
    current.push(handler);
    this.handlers.set(method, current);
    return () => {
      const list = this.handlers.get(method);
      if (!list) return;
      const idx = list.indexOf(handler);
      if (idx !== -1) list.splice(idx, 1);
      if (list.length === 0) this.handlers.delete(method);
    };
  }

  /** Drop queued tails; a new connection does not wait on a dead peer's handlers. */
  clearQueues(): void {
    this.queues.clear();
  }

  /** Number of retained tails; one per method with a pending handler. */
  get pendingCount(): number {
    return this.queues.size;
  }

  async flush(method?: string): Promise<void> {
    if (method !== undefined) {
      // Drain until the queue is empty, not just until the tail captured at
      // call time settles: a frame dispatched WHILE this flush awaits chains
      // behind that snapshot, and a verdict read right after flush() would
      // miss it (#1511). A tail deletes itself the moment it settles
      // (#1191), so an absent entry means the queue has drained.
      for (;;) {
        const tail = this.queues.get(method);
        if (!tail) return;
        await tail;
      }
    }
    // Same drain for every method: re-snapshot until no tails remain, since
    // a settled tail deletes itself and any chained successor must settle too.
    for (;;) {
      const tails = [...this.queues.values()];
      if (tails.length === 0) return;
      await Promise.all(tails);
    }
  }

  dispatch(method: string, params: unknown): void {
    // Copy at DISPATCH time: the handler list is live, and an unsubscribe
    // between frame arrival and chain execution must not skip a handler.
    const snapshot = [...(this.handlers.get(method) ?? [])];
    if (snapshot.length === 0) return;
    const prev = this.queues.get(method) ?? Promise.resolve();
    const next = prev
      .then(async () => {
        for (const handler of [...snapshot]) {
          try {
            await handler(params);
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err);
            logger.error(`notification handler for ${method} threw: ${msg}`);
          }
        }
      })
      .finally(() => {
        // Only the current tail may remove its own entry: a newer frame must
        // not lose the predecessor it is chained behind (#1191).
        if (this.queues.get(method) === next) this.queues.delete(method);
      });
    this.queues.set(method, next);
  }
}
