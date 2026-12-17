/** #1200: canonical paths and validated public roots, with tempdir seams. */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as http from "node:http";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { createStaticServe, validatePublicDir } from "./staticServe.js";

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

async function fixture() {
  const dir = await fs.promises.mkdtemp(path.join(os.tmpdir(), "kervan-1200-"));
  const outside = await fs.promises.mkdtemp(
    path.join(os.tmpdir(), "kervan-1200-outside-"),
  );
  await fs.promises.writeFile(path.join(dir, "index.html"), "<!doctype html>");
  await fs.promises.writeFile(path.join(outside, "secret.txt"), "TOP SECRET");
  return { dir, outside };
}

describe("canonical static containment (#1200)", () => {
  test("a symlink inside the public root cannot read outside it", async () => {
    const { dir, outside } = await fixture();
    try {
      await fs.promises.symlink(
        path.join(outside, "secret.txt"),
        path.join(dir, "linked.txt"),
      );
      const serve = createStaticServe(dir);
      await withServer(
        (req, res) => {
          const urlPath = new URL(req.url || "/", "http://localhost").pathname;
          void serve(res, urlPath, req);
        },
        async (origin) => {
          const escaped = await fetch(`${origin}/linked.txt`);
          assert.equal(escaped.status, 403);
          assert.doesNotMatch(await escaped.text(), /TOP SECRET/);
          const valid = await fetch(`${origin}/index.html`);
          assert.equal(valid.status, 200);
          assert.match(await valid.text(), /doctype html/);
        },
      );
    } finally {
      await fs.promises.rm(dir, { recursive: true, force: true });
      await fs.promises.rm(outside, { recursive: true, force: true });
    }
  });

  test("public-dir validation rejects a symlinked index and accepts a real one", async () => {
    const { dir, outside } = await fixture();
    try {
      assert.equal(validatePublicDir(dir), await fs.promises.realpath(dir));
      await fs.promises.rm(path.join(dir, "index.html"));
      await fs.promises.writeFile(path.join(outside, "index.html"), "outside");
      await fs.promises.symlink(
        path.join(outside, "index.html"),
        path.join(dir, "index.html"),
      );
      assert.equal(validatePublicDir(dir), null);
    } finally {
      await fs.promises.rm(dir, { recursive: true, force: true });
      await fs.promises.rm(outside, { recursive: true, force: true });
    }
  });
});
