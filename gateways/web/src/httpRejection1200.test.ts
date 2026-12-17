/** #1200: pre-handshake and static-file refusals share a keyed throttle. */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as http from "node:http";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { createAuthGate } from "./authSession.js";
import { createAuthThrottle } from "./authThrottle.js";
import { createRejectionLog } from "./rejectionLog.js";
import { createHttpHandler } from "./server.js";
import { createStaticServe } from "./staticServe.js";

async function withServer(
  handler: http.RequestListener,
  run: (origin: string) => Promise<void>,
): Promise<void> {
  const server = http.createServer(handler);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (address === null || typeof address === "string")
    throw new Error("ephemeral server has no port");
  try {
    await run(`http://127.0.0.1:${address.port}`);
  } finally {
    await new Promise<void>((resolve, reject) =>
      server.close((err) => (err ? reject(err) : resolve())),
    );
  }
}

function refusalSeam() {
  const warnings: string[] = [];
  let now = 1_000_000;
  return {
    warnings,
    advance: () => {
      now += 60_001;
    },
    log: createRejectionLog({ warn: (m) => warnings.push(m), now: () => now }),
    gate: createAuthGate("secret-token", {
      throttle: createAuthThrottle({ baseDelayMs: 0, maxDelayMs: 0 }),
      nowMs: () => now,
    }),
  };
}

describe("throttled HTTP refusals (#1200)", () => {
  test("/api/auth 401s collapse to one journal line per key", async () => {
    const seam = refusalSeam();
    const handler = createHttpHandler(async () => {}, {
      expectedToken: "secret-token",
      authGate: seam.gate,
      rejectionLog: seam.log,
    });
    await withServer(handler, async (origin) => {
      for (let i = 0; i < 12; i++) {
        const res = await fetch(`${origin}/api/auth?[REDACTED]`);
        assert.equal(res.status, i < 8 ? 401 : 429);
        await res.text();
      }
      assert.equal(seam.warnings.length, 1);
      assert.match(seam.warnings[0], /refusal on auth probe/);
      seam.advance();
      const res = await fetch(`${origin}/api/auth?[REDACTED]`);
      await res.text();
      assert.equal(seam.warnings.length, 2);
      assert.match(seam.warnings[1], /suppressed 11/);
    });
  });

  test("entry-document 401s are throttled by path and remote", async () => {
    const seam = refusalSeam();
    const handler = createHttpHandler(async () => {}, {
      expectedToken: "secret-token",
      authGate: seam.gate,
      rejectionLog: seam.log,
    });
    await withServer(handler, async (origin) => {
      for (let i = 0; i < 10; i++) {
        const res = await fetch(`${origin}/`);
        assert.equal(res.status, i < 8 ? 401 : 429);
        await res.text();
      }
      assert.equal(seam.warnings.length, 1);
      assert.match(seam.warnings[0], /static request for \//);
      seam.advance();
      const res = await fetch(`${origin}/`);
      await res.text();
      assert.equal(seam.warnings.length, 2);
      assert.match(seam.warnings[1], /suppressed 9/);
    });
  });

  test("static 404s are throttled, not one error line per scanner hit", async () => {
    const dir = await fs.promises.mkdtemp(
      path.join(os.tmpdir(), "kervan-1200-"),
    );
    await fs.promises.writeFile(path.join(dir, "index.html"), "ok");
    const seam = refusalSeam();
    try {
      const serve = createStaticServe(dir, { rejectionLog: seam.log });
      const handler = (req: http.IncomingMessage, res: http.ServerResponse) => {
        void serve(res, "/always-missing.js", req);
      };
      await withServer(handler, async (origin) => {
        for (let i = 0; i < 12; i++) {
          const res = await fetch(`${origin}/always-missing.js`);
          assert.equal(res.status, 404);
          await res.text();
        }
        assert.equal(seam.warnings.length, 1);
        assert.match(seam.warnings[0], /404 for/);
        seam.advance();
        const res = await fetch(`${origin}/always-missing.js`);
        await res.text();
        assert.equal(seam.warnings.length, 2);
        assert.match(seam.warnings[1], /suppressed 11/);
      });
    } finally {
      await fs.promises.rm(dir, { recursive: true, force: true });
    }
  });

  test("an expired overflow rollup is flushed with its count (#1224 review)", () => {
    let now = 1_000;
    const warnings: string[] = [];
    const log = createRejectionLog({
      warn: (m) => warnings.push(m),
      now: () => now,
      maxKeys: 1,
      windowMs: 100,
    });
    log.log("a", "first a");
    log.log("b", "first b"); // map full → overflow rollup
    for (let i = 0; i < 5; i++) log.log("b", "more b");
    assert.equal(warnings.length, 2); // first a + first overflow rollup
    now += 101;
    log.log("a", "again a"); // expired key retires the stale rollup
    assert.ok(
      warnings.some((line) =>
        /distinct-value rollup \(suppressed 5\)/.test(line),
      ),
      warnings.join("\n"),
    );
  });
});
