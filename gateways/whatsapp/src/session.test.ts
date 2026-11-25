import { strict as assert } from "node:assert";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { retryDelayMs, SessionManager } from "./session.js";

/** A throwaway credential directory: a test never reads the operator's. */
const tempAuthDir = () => fs.mkdtempSync(path.join(os.tmpdir(), "wa-auth-"));

test("retry delay grows exponentially and stays bounded", () => {
  assert.equal(retryDelayMs(1), 3_000);
  assert.equal(retryDelayMs(2), 6_000);
  assert.equal(retryDelayMs(5), 30_000);
  assert.equal(retryDelayMs(100), 30_000);
});

test("disconnect is idempotent before initialization", async () => {
  const session = new SessionManager(tempAuthDir());

  assert.equal(session.getLifecycleState(), "idle");
  await session.disconnect();
  await session.disconnect();

  assert.equal(session.isConnected(), false);
  assert.equal(session.getSocket(), null);
  assert.equal(session.getLifecycleState(), "stopping");
});
