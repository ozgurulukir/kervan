/**
 * CatalogWatch: Resumable, ordered event watch cursor for Kervan Gateway SDK.
 *
 * Implements gap-free, at-least-once event delivery with automatic resumption
 * from persistent consumer checkpoints.
 */

import type { IpcClient } from "../client.js";
import type { CatalogEventNotification } from "../protocol/payloads.js";

export interface CatalogWatchOptions {
  client: IpcClient;
  consumerName?: string;
  fromSeq?: number;
  streamPrefix?: string;
  eventTypes?: string[];
  autoCheckpoint?: boolean;
  onEvent: (event: CatalogEventNotification) => void | Promise<void>;
  onError?: (error: Error) => void;
}

export class CatalogWatch {
  private readonly client: IpcClient;
  private readonly consumerName?: string;
  private readonly streamPrefix?: string;
  private readonly eventTypes?: string[];
  private readonly autoCheckpoint: boolean;
  private readonly onEvent: (
    event: CatalogEventNotification,
  ) => void | Promise<void>;
  private readonly onError?: (error: Error) => void;

  private unregisterNotification?: () => void;
  private _lastDeliveredSeq = -1;
  private _active = false;
  private processingQueue: Promise<void> = Promise.resolve();

  constructor(options: CatalogWatchOptions) {
    this.client = options.client;
    this.consumerName = options.consumerName;
    this.streamPrefix = options.streamPrefix;
    this.eventTypes = options.eventTypes;
    this.autoCheckpoint =
      options.autoCheckpoint ?? Boolean(options.consumerName);
    this.onEvent = options.onEvent;
    this.onError = options.onError;

    if (options.fromSeq !== undefined) {
      this._lastDeliveredSeq = options.fromSeq - 1;
    }
  }

  get lastDeliveredSeq(): number {
    return this._lastDeliveredSeq;
  }

  get isActive(): boolean {
    return this._active;
  }

  /**
   * Start watching catalog events.
   * If a consumerName is provided and no explicit fromSeq was given,
   * queries the daemon for the last checkpoint and resumes from checkpoint + 1.
   */
  async start(): Promise<void> {
    if (this._active) {
      return;
    }

    let startSeq =
      this._lastDeliveredSeq >= 0 ? this._lastDeliveredSeq + 1 : undefined;

    // If no explicit starting sequence was set, check persistent checkpoint
    if (startSeq === undefined && this.consumerName) {
      try {
        const cp = await this.client.call("catalogCheckpoint", {
          consumer: this.consumerName,
        });
        if (cp.seq !== null && cp.seq !== undefined) {
          this._lastDeliveredSeq = cp.seq;
          startSeq = cp.seq + 1;
        }
      } catch (err) {
        if (this.onError) {
          this.onError(err instanceof Error ? err : new Error(String(err)));
        }
      }
    }

    // Register notification listener before issuing catalogWatch call
    this.unregisterNotification = this.client.onNotification(
      "catalog/event",
      (params: unknown) => {
        this.handleEventNotification(params as CatalogEventNotification);
      },
    );

    try {
      await this.client.call("catalogWatch", {
        from_seq: startSeq,
        filter: {
          stream_prefix: this.streamPrefix,
          event_types: this.eventTypes,
        },
      });
      this._active = true;
    } catch (err) {
      this.stop();
      throw err;
    }
  }

  /**
   * Query the current persistent checkpoint for this consumer.
   */
  async getCheckpoint(): Promise<number | null> {
    if (!this.consumerName) {
      return null;
    }
    const res = await this.client.call("catalogCheckpoint", {
      consumer: this.consumerName,
    });
    return res.seq;
  }

  /**
   * Persist a checkpoint for this consumer.
   */
  async checkpoint(seq?: number): Promise<number | null> {
    if (!this.consumerName) {
      return null;
    }
    const targetSeq = seq ?? this._lastDeliveredSeq;
    if (targetSeq < 0) {
      return null;
    }

    const res = await this.client.call("catalogCheckpoint", {
      consumer: this.consumerName,
      seq: targetSeq,
    });
    return res.seq;
  }

  /**
   * Wait for all pending asynchronous event handling and checkpoints to settle.
   */
  async waitForPending(): Promise<void> {
    await this.processingQueue;
  }

  /**
   * Stop watching events and clean up listeners.
   */
  stop(): void {
    if (this.unregisterNotification) {
      this.unregisterNotification();
      this.unregisterNotification = undefined;
    }
    this._active = false;
  }

  private handleEventNotification(
    event: CatalogEventNotification,
  ): Promise<void> {
    if (!event || typeof event.seq !== "number") {
      return Promise.resolve();
    }

    this.processingQueue = this.processingQueue
      .then(async () => {
        if (!this._active) {
          return;
        }
        // Dedup: skip already seen or older sequence numbers inside the serialized queue
        if (
          this._lastDeliveredSeq >= 0 &&
          event.seq <= this._lastDeliveredSeq
        ) {
          return;
        }
        await this.onEvent(event);
        if (this.autoCheckpoint && this.consumerName) {
          await this.checkpoint(event.seq);
        }
        // Only advance the in-memory cursor once the checkpoint is durable.
        // A failed checkpoint must leave the event eligible for redelivery.
        this._lastDeliveredSeq = Math.max(this._lastDeliveredSeq, event.seq);
      })
      .catch((err) => {
        if (this.onError) {
          this.onError(err instanceof Error ? err : new Error(String(err)));
        }
      });

    return this.processingQueue;
  }
}
