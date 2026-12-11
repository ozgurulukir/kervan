/**
 * Per-sender FIFO message queue.
 * Ensures only one message is processed per sender at a time.
 * Includes message ID deduplication with LRU eviction.
 */

export interface QueueEntry {
  sender: string;
  text: string;
  receivedAt: number;
  /** Attachment blocks (e.g. a docUpload document) submitted with this entry. */
  attachments?: unknown[];
  /** Serialized size of {@link QueueEntry.attachments}, charged to the budget. */
  attachmentBytes?: number;
}

const MSG_ID_CACHE_SIZE = 1000;

/**
 * Global cap on attachment bytes held across ALL queues at once. A 10 MB
 * document arrives as ~13.3 MB of base64, and entries drain one turn at a
 * time behind the single active-sender slot — without a budget, documents
 * sent while one long turn runs would accumulate up to `maxQueueSize` blobs
 * per sender (well over a gigabyte of RSS). 64 MiB gives ~4 documents of
 * headroom; an enqueue past the cap is rejected and answered, never dropped
 * silently.
 */
export const MAX_QUEUED_ATTACHMENT_BYTES = 64 * 1024 * 1024;

/** Serialized byte cost of an attachment list, as charged to the budget. */
export function attachmentBudgetCost(
  attachments: unknown[] | undefined,
): number {
  if (!attachments?.length) return 0;
  return JSON.stringify(attachments).length;
}

export class MessageQueue {
  private queues = new Map<string, QueueEntry[]>();
  private processing = new Set<string>();
  private seenMsgIds = new Map<string, number>(); // msgId → timestamp
  /** Total attachment bytes currently held across all queues. */
  private queuedAttachmentBytes = 0;

  /**
   * Check if a message ID has been seen before (deduplication).
   * Returns true if the message is a duplicate.
   */
  isDuplicate(msgId: string): boolean {
    if (this.seenMsgIds.has(msgId)) return true;
    this.seenMsgIds.set(msgId, Date.now());
    // LRU eviction: remove oldest entries when cache exceeds limit
    if (this.seenMsgIds.size > MSG_ID_CACHE_SIZE) {
      const entries = Array.from(this.seenMsgIds.entries());
      entries.sort((a, b) => a[1] - b[1]);
      for (let i = 0; i < 100 && i < entries.length; i++) {
        this.seenMsgIds.delete(entries[i][0]);
      }
    }
    return false;
  }

  /**
   * Enqueue a message for a sender, optionally carrying attachment blocks
   * that `processQueue` forwards via `submitMessage`.
   * Returns false if the queue has reached maxQueueSize, or if the entry's
   * attachments would push the global attachment budget
   * ({@link MAX_QUEUED_ATTACHMENT_BYTES}) over its cap.
   */
  enqueue(
    sender: string,
    message: string,
    maxQueueSize: number = 100,
    attachments?: unknown[],
  ): boolean {
    if (this.queueLength(sender) >= maxQueueSize) return false;
    const bytes = attachmentBudgetCost(attachments);
    if (this.queuedAttachmentBytes + bytes > MAX_QUEUED_ATTACHMENT_BYTES) {
      return false;
    }
    const entry: QueueEntry = {
      sender,
      text: message,
      receivedAt: Date.now(),
      ...(bytes > 0 ? { attachments, attachmentBytes: bytes } : {}),
    };
    this.queuedAttachmentBytes += bytes;
    const queue = this.queues.get(sender);
    if (queue) {
      queue.push(entry);
    } else {
      this.queues.set(sender, [entry]);
    }
    return true;
  }

  /**
   * Peek at the next message for a sender without removing it from the queue.
   */
  peek(sender: string): QueueEntry | null {
    const queue = this.queues.get(sender);
    if (!queue || queue.length === 0) return null;
    return queue[0];
  }

  /**
   * Dequeue the next message for a sender (FIFO).
   * Returns null if the queue is empty.
   */
  dequeue(sender: string): QueueEntry | null {
    const queue = this.queues.get(sender);
    if (!queue || queue.length === 0) return null;
    const entry = queue.shift()!;
    this.queuedAttachmentBytes -= entry.attachmentBytes ?? 0;
    return entry;
  }

  /**
   * Put a previously dequeued entry back at the head of its sender's
   * queue (the turn slot was lost between dequeue and submit).
   * Restores the attachment-budget charge `dequeue` released.
   */
  unshift(entry: QueueEntry): void {
    const queue = this.queues.get(entry.sender) ?? [];
    queue.unshift(entry);
    this.queues.set(entry.sender, queue);
    this.queuedAttachmentBytes += entry.attachmentBytes ?? 0;
  }

  /** Attachment bytes currently held across all queues (budget accounting). */
  currentAttachmentBytes(): number {
    return this.queuedAttachmentBytes;
  }

  /**
   * Check if a sender currently has a message being processed.
   */
  isProcessing(sender: string): boolean {
    return this.processing.has(sender);
  }

  /**
   * Mark a sender as currently processing.
   */
  startProcessing(sender: string): void {
    this.processing.add(sender);
  }

  /**
   * Mark a sender as done processing.
   */
  finishProcessing(sender: string): void {
    this.processing.delete(sender);
  }

  /**
   * Check if a sender has queued messages.
   */
  hasQueued(sender: string): boolean {
    const queue = this.queues.get(sender);
    return !!queue && queue.length > 0;
  }

  /**
   * Get the queue length for a sender.
   */
  queueLength(sender: string): number {
    return this.queues.get(sender)?.length ?? 0;
  }
}
