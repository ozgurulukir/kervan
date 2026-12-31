/**
 * #1511: a one-shot turn must not report success while an `error` event is
 * still queued behind a permission handler.
 *
 * `NotificationDispatch` serializes `stream/event` handlers per method, and
 * the permission_request handler awaits `control.request`. So when the
 * `submitMessage` RPC resolves, an `error` event dispatched just before it
 * may not have run yet: `lastError` is still null and `--json` emitted
 * `success: true` with exit code 0 for a failed turn. `executeOneShot` now
 * awaits `flushNotifications("stream/event")` before reading `lastError`.
 *
 * Hermetic: the real NotificationDispatch drives a fake client/control —
 * no daemon, socket, home directory, or store is touched.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { NotificationDispatch } from "../clientNotifications.js";
import type { IpcClient } from "../client.js";
import type { ControlChannel } from "../controlChannel.js";
import { executeOneShot } from "./oneShot.js";

function deferred<T = void>() {
  let resolve!: (v: T | PromiseLike<T>) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

const tick = () => new Promise<void>((r) => setImmediate(r));

/** Run executeOneShot in --json mode with stdout/stderr/exitCode captured. */
async function runOneShot(
  client: IpcClient,
  control: ControlChannel,
): Promise<{ logs: string[]; exitCode: number }> {
  const logs: string[] = [];
  const origLog = console.log;
  const origExitCode = process.exitCode;
  console.log = (...args: unknown[]) => logs.push(args.map(String).join(" "));
  try {
    await executeOneShot(client, {}, control, "prompt", true, false, false);
    return { logs, exitCode: process.exitCode as number };
  } finally {
    console.log = origLog;
    process.exitCode = origExitCode;
  }
}

describe("one-shot error flush (#1511)", () => {
  test("error queued behind a pending permission handler still fails the turn", async () => {
    const dispatch = new NotificationDispatch();
    const permissionGate = deferred();
    const submitStarted = deferred();
    let flushed = false;

    const fakeClient = {
      async request(method: string) {
        if (method === "submitMessage") {
          // Both events arrive before the RPC resolves; the error is chained
          // behind the permission handler that awaits the control channel.
          dispatch.dispatch("stream/event", {
            type: "permission_request",
            tool_use_id: "t1",
            tool_name: "Bash",
          });
          dispatch.dispatch("stream/event", {
            type: "error",
            code: "E_PROVIDER",
            message: "provider 5xx",
          });
          submitStarted.resolve();
        }
        return {};
      },
      onNotification(method: string, handler: (p: unknown) => unknown) {
        return dispatch.on(method, handler as never);
      },
      async flushNotifications(method?: string) {
        flushed = true;
        await dispatch.flush(method);
      },
      async disconnect() {},
    };
    const fakeControl = {
      request: () => permissionGate.promise,
      async close() {},
    };

    const pending = runOneShot(
      fakeClient as unknown as IpcClient,
      fakeControl as unknown as ControlChannel,
    );
    await submitStarted.promise;
    await tick();
    // Let the stuck permission handler finish; the queued error must have
    // been flushed and read before the verdict is computed.
    permissionGate.resolve();
    const { logs, exitCode } = await pending;

    assert.equal(exitCode, 1, "failed turn must exit non-zero");
    assert.equal(flushed, true, "executeOneShot must flush stream/event");
    assert.equal(logs.length, 1);
    const doc = JSON.parse(logs[0]);
    assert.equal(doc.success, false);
    assert.deepEqual(doc.error, {
      code: "E_PROVIDER",
      message: "provider 5xx",
    });
  });

  test("a clean turn with an empty queue still reports success", async () => {
    const dispatch = new NotificationDispatch();
    const fakeClient = {
      async request(method: string) {
        if (method === "submitMessage") {
          dispatch.dispatch("stream/event", {
            type: "assistant_chunk",
            content: "done",
          });
        }
        return {};
      },
      onNotification(method: string, handler: (p: unknown) => unknown) {
        return dispatch.on(method, handler as never);
      },
      async flushNotifications(method?: string) {
        await dispatch.flush(method);
      },
      async disconnect() {},
    };
    const fakeControl = {
      async request() {},
      async close() {},
    };

    const { logs, exitCode } = await runOneShot(
      fakeClient as unknown as IpcClient,
      fakeControl as unknown as ControlChannel,
    );
    assert.equal(exitCode, 0);
    const doc = JSON.parse(logs[0]);
    assert.equal(doc.success, true);
    assert.equal(doc.response, "done");
  });
});
