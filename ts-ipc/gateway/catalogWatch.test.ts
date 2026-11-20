import { describe, it } from "node:test";
import * as assert from "node:assert";
import { CatalogWatch } from "./catalogWatch.js";
import type { IpcClient } from "../client.js";
import type { CatalogEventNotification } from "../protocol/payloads.js";

describe("Gateway CatalogWatch Cursor", () => {
  it("starts watching and receives ordered events with dedup", async () => {
    let watchCallParams: unknown = null;
    let notifHandler: ((params: unknown) => void) | null = null;

    const mockClient = {
      call: async (method: string, params: unknown) => {
        if (method === "catalogWatch") {
          watchCallParams = params;
          return { status: "watching", from_seq: null };
        }
        throw new Error(`Unexpected method: ${method}`);
      },
      onNotification: (method: string, handler: (params: unknown) => void) => {
        if (method === "catalog/event") {
          notifHandler = handler;
        }
        return () => {
          notifHandler = null;
        };
      },
    } as unknown as IpcClient;

    const delivered: CatalogEventNotification[] = [];
    const watcher = new CatalogWatch({
      client: mockClient,
      streamPrefix: "urn:kervan:doc:",
      onEvent: (event) => {
        delivered.push(event);
      },
    });

    await watcher.start();
    assert.strictEqual(watcher.isActive, true);
    assert.deepStrictEqual(watchCallParams, {
      from_seq: undefined,
      filter: {
        stream_prefix: "urn:kervan:doc:",
        event_types: undefined,
      },
    });

    // Simulate arriving notifications
    const event1: CatalogEventNotification = {
      seq: 1,
      stream_id: "urn:kervan:doc:1",
      version: 1,
      event_type: "catalog.entry_created",
      schema_ver: 1,
      payload: "{}",
      recorded_at: "2026-10-05T00:00:00Z",
    };
    const event2: CatalogEventNotification = {
      seq: 2,
      stream_id: "urn:kervan:doc:2",
      version: 1,
      event_type: "catalog.entry_created",
      schema_ver: 1,
      payload: "{}",
      recorded_at: "2026-10-05T00:00:01Z",
    };

    assert.ok(notifHandler !== null);
    notifHandler!(event1);
    // Duplicate delivery
    notifHandler!(event1);
    // Older seq
    notifHandler!({ ...event1, seq: 0 });
    // Next event
    notifHandler!(event2);

    await watcher.waitForPending();

    assert.strictEqual(delivered.length, 2);
    assert.strictEqual(delivered[0].seq, 1);
    assert.strictEqual(delivered[1].seq, 2);
    assert.strictEqual(watcher.lastDeliveredSeq, 2);

    watcher.stop();
    assert.strictEqual(watcher.isActive, false);
  });

  it("resumes from persistent checkpoint when consumerName is given", async () => {
    let fetchedConsumer: string | null = null;
    let watchStartSeq: number | undefined = undefined;
    const checkpointsWritten: { consumer: string; seq?: number }[] = [];

    const mockClient = {
      call: async (method: string, params: Record<string, unknown>) => {
        if (method === "catalogCheckpoint") {
          if (params.seq !== undefined) {
            checkpointsWritten.push({
              consumer: params.consumer as string,
              seq: params.seq as number,
            });
            return {
              consumer: params.consumer,
              seq: params.seq,
              updated: true,
            };
          } else {
            fetchedConsumer = params.consumer as string;
            return { consumer: params.consumer, seq: 42 };
          }
        }
        if (method === "catalogWatch") {
          watchStartSeq = params.from_seq as number | undefined;
          return { status: "watching", from_seq: watchStartSeq };
        }
        throw new Error(`Unexpected method: ${method}`);
      },
      onNotification: (
        _method: string,
        _handler: (params: unknown) => void,
      ) => {
        return () => {};
      },
    } as unknown as IpcClient;

    const delivered: CatalogEventNotification[] = [];
    const watcher = new CatalogWatch({
      client: mockClient,
      consumerName: "gateway-telegram",
      onEvent: (event) => {
        delivered.push(event);
      },
    });

    await watcher.start();
    assert.strictEqual(fetchedConsumer, "gateway-telegram");
    // Resumes at checkpoint (42) + 1 = 43
    assert.strictEqual(watchStartSeq, 43);
    assert.strictEqual(watcher.lastDeliveredSeq, 42);

    // Explicit checkpoint write
    await watcher.checkpoint(50);
    assert.deepStrictEqual(checkpointsWritten, [
      { consumer: "gateway-telegram", seq: 50 },
    ]);

    watcher.stop();
  });

  it("does not advance the cursor when checkpoint persistence fails", async () => {
    let notifHandler: ((params: unknown) => void) | null = null;
    let checkpointAttempts = 0;
    const mockClient = {
      call: async (method: string, params: Record<string, unknown>) => {
        if (method === "catalogWatch") return { status: "watching" };
        if (method === "catalogCheckpoint") {
          if (params.seq !== undefined) {
            checkpointAttempts++;
            throw new Error("checkpoint write failed");
          }
          return { consumer: params.consumer, seq: null };
        }
        throw new Error(`Unexpected method: ${method}`);
      },
      onNotification: (_m: string, h: (params: unknown) => void) => {
        notifHandler = h;
        return () => {};
      },
    } as unknown as IpcClient;

    const errors: Error[] = [];
    const watcher = new CatalogWatch({
      client: mockClient,
      consumerName: "gateway-web",
      onEvent: () => {},
      onError: (err) => errors.push(err),
    });
    await watcher.start();

    notifHandler!({
      seq: 7,
      stream_id: "urn:kervan:doc:7",
      version: 1,
      event_type: "catalog.entry_created",
      schema_ver: 1,
      payload: "{}",
      recorded_at: "2026-10-05T00:00:00Z",
    });
    await watcher.waitForPending();

    assert.equal(checkpointAttempts, 1);
    assert.equal(
      watcher.lastDeliveredSeq,
      -1,
      "cursor must not advance when checkpoint persistence fails",
    );
    assert.equal(errors.length, 1);
    watcher.stop();
  });

  it("redelivers event after failed onEvent handler (#527)", async () => {
    let notifHandler: ((params: unknown) => void) | null = null;
    const mockClient = {
      call: async () => ({ status: "watching" }),
      onNotification: (_m: string, h: (params: unknown) => void) => {
        notifHandler = h;
        return () => {};
      },
    } as unknown as IpcClient;

    let attempts = 0;
    const successfulEvents: CatalogEventNotification[] = [];
    const watcher = new CatalogWatch({
      client: mockClient,
      onEvent: (event) => {
        attempts++;
        if (attempts === 1) {
          throw new Error("handler failure");
        }
        successfulEvents.push(event);
      },
    });

    await watcher.start();
    const event: CatalogEventNotification = {
      seq: 10,
      stream_id: "urn:kervan:doc:10",
      version: 1,
      event_type: "catalog.entry_created",
      schema_ver: 1,
      payload: "{}",
      recorded_at: "2026-10-05T00:00:00Z",
    };

    notifHandler!(event);
    await watcher.waitForPending();
    // Failed on first attempt, lastDeliveredSeq should NOT have advanced to 10
    assert.strictEqual(watcher.lastDeliveredSeq, -1);
    assert.strictEqual(successfulEvents.length, 0);

    // Redelivery
    notifHandler!(event);
    await watcher.waitForPending();
    assert.strictEqual(successfulEvents.length, 1);
    assert.strictEqual(watcher.lastDeliveredSeq, 10);

    watcher.stop();
  });
});
