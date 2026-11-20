/**
 * Per-chat message queue (one message at a time per chat) with attachment support (#471, #532).
 */
export interface QueuedTelegramMessage {
  text: string;
  attachments?: Record<string, unknown>[];
}

export class ChatQueue<T = string | QueuedTelegramMessage> {
  private queues = new Map<number, T[]>();
  private processing = new Set<number>();

  enqueue(chatId: number, item: T): void {
    const q = this.queues.get(chatId) ?? [];
    q.push(item);
    this.queues.set(chatId, q);
  }

  dequeue(chatId: number): T | undefined {
    const q = this.queues.get(chatId);
    if (!q || q.length === 0) return undefined;
    return q.shift();
  }

  /** Read the next message without removing it (turn-ownership safety). */
  peek(chatId: number): T | undefined {
    const q = this.queues.get(chatId);
    if (!q || q.length === 0) return undefined;
    return q[0];
  }

  hasQueued(chatId: number): boolean {
    const q = this.queues.get(chatId);
    return !!q && q.length > 0;
  }

  length(chatId: number): number {
    return this.queues.get(chatId)?.length ?? 0;
  }

  isProcessing(chatId: number): boolean {
    return this.processing.has(chatId);
  }

  startProcessing(chatId: number): void {
    this.processing.add(chatId);
  }

  finishProcessing(chatId: number): void {
    this.processing.delete(chatId);
  }
}
