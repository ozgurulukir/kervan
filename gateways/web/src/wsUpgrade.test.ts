import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import type * as http from "http";
import type { Duplex } from "stream";
import type { WebSocketServer } from "ws";
import { createUpgradeHandler } from "./wsUpgrade.js";
import { createSessionCredential } from "./authSession.js";
import { createRejectionLog } from "./rejectionLog.js";

const EXPECTED = "test-upgrade-token-0123456789abcdef";
const SESSION = createSessionCredential(EXPECTED);

function makeFakeSocket() {
  const chunks: string[] = [];
  let destroyed = false;
  const emitter = new EventEmitter();
  const socket = Object.assign(emitter, {
    write(chunk: string | Buffer) {
      chunks.push(typeof chunk === "string" ? chunk : chunk.toString("utf-8"));
      return true;
    },
    destroy() {
      destroyed = true;
      return socket;
    },
  }) as unknown as Duplex;
  return {
    socket,
    get response() {
      return chunks.join("");
    },
    get destroyed() {
      return destroyed;
    },
  };
}

function makeFakeWss() {
  let upgraded = 0;
  const wss = {
    clients: new Set(),
    handleUpgrade(
      _req: http.IncomingMessage,
      _socket: Duplex,
      _head: Buffer,
      cb: (ws: unknown) => void,
    ) {
      upgraded += 1;
      cb({});
    },
    emit() {
      return true;
    },
  } as unknown as WebSocketServer;
  return {
    wss,
    get upgraded() {
      return upgraded;
    },
  };
}

function makeReq(
  url: string,
  headers: Record<string, string | undefined> = {},
): http.IncomingMessage {
  return {
    url,
    headers: {
      host: "127.0.0.1:4200",
      origin: "http://127.0.0.1:4200",
      ...headers,
    },
    socket: { remoteAddress: "127.0.0.1" },
  } as unknown as http.IncomingMessage;
}

describe("createUpgradeHandler cookie & token auth (#733)", () => {
  test("accepts cookie-only WebSocket upgrade on loopback with matching Origin", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });

    handler(
      makeReq("/", { cookie: `kervan_web_token=${SESSION}` }),
      fakeSock.socket,
      Buffer.alloc(0),
    );

    assert.equal(fakeWss.upgraded, 1);
    assert.equal(fakeSock.destroyed, false);
    assert.equal(fakeSock.response, "");
  });

  test("rejects cookie-only upgrade with bad Origin (403)", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });

    handler(
      makeReq("/", {
        origin: "https://evil.example",
        cookie: `kervan_web_token=${SESSION}`,
      }),
      fakeSock.socket,
      Buffer.alloc(0),
    );

    assert.equal(fakeWss.upgraded, 0);
    assert.equal(fakeSock.destroyed, true);
    assert.match(fakeSock.response, /^HTTP\/1\.1 403 Forbidden/);
  });

  test("rejects cookie-only upgrade with non-loopback Host (403)", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });

    handler(
      makeReq("/", {
        host: "evil.example:4200",
        origin: "http://evil.example:4200",
        cookie: `kervan_web_token=${SESSION}`,
      }),
      fakeSock.socket,
      Buffer.alloc(0),
    );

    assert.equal(fakeWss.upgraded, 0);
    assert.equal(fakeSock.destroyed, true);
    assert.match(fakeSock.response, /^HTTP\/1\.1 403 Forbidden/);
  });

  test("still accepts ?token= query parameter without a cookie", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });

    handler(makeReq(`/?token=${EXPECTED}`), fakeSock.socket, Buffer.alloc(0));

    assert.equal(fakeWss.upgraded, 1);
    assert.equal(fakeSock.destroyed, false);
  });

  test("rejects wrong ?token= even when a valid cookie is also present (401)", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });

    handler(
      makeReq(`/?token=${EXPECTED}x`, {
        cookie: `kervan_web_token=${SESSION}`,
      }),
      fakeSock.socket,
      Buffer.alloc(0),
    );

    assert.equal(fakeWss.upgraded, 0);
    assert.equal(fakeSock.destroyed, true);
    assert.match(fakeSock.response, /^HTTP\/1\.1 401 Unauthorized/);
  });

  test("empty ?token= falls through to a valid cookie", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });

    handler(
      makeReq("/?token=", { cookie: `kervan_web_token=${SESSION}` }),
      fakeSock.socket,
      Buffer.alloc(0),
    );

    assert.equal(fakeWss.upgraded, 1);
    assert.equal(fakeSock.destroyed, false);
  });

  test("a raw master token cookie is not a session credential (401)", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });
    handler(
      makeReq("/", { cookie: `kervan_web_token=${EXPECTED}` }),
      fakeSock.socket,
      Buffer.alloc(0),
    );
    assert.equal(fakeWss.upgraded, 0);
    assert.equal(fakeSock.destroyed, true);
    assert.match(fakeSock.response, /^HTTP\/1\.1 401 Unauthorized/);
  });

  test("an expired session credential is refused (401)", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });
    const stale = createSessionCredential(EXPECTED, 1_000, 1);
    handler(
      makeReq("/", { cookie: `kervan_web_token=${stale}` }),
      fakeSock.socket,
      Buffer.alloc(0),
    );
    assert.equal(fakeWss.upgraded, 0);
    assert.equal(fakeSock.destroyed, true);
    assert.match(fakeSock.response, /^HTTP\/1\.1 401 Unauthorized/);
  });

  test("a tampered session signature is refused (401)", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });
    const parts = SESSION.split(".");
    parts[3] = (parts[3][0] === "0" ? "1" : "0") + parts[3].slice(1);
    handler(
      makeReq("/", { cookie: `kervan_web_token=${parts.join(".")}` }),
      fakeSock.socket,
      Buffer.alloc(0),
    );
    assert.equal(fakeWss.upgraded, 0);
    assert.equal(fakeSock.destroyed, true);
    assert.match(fakeSock.response, /^HTTP\/1\.1 401 Unauthorized/);
  });

  test("a credential signed with another master token is refused (401)", () => {
    const fakeWss = makeFakeWss();
    const fakeSock = makeFakeSocket();
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
    });
    const foreign = createSessionCredential("other-token-0123456789abcdef");
    handler(
      makeReq("/", { cookie: `kervan_web_token=${foreign}` }),
      fakeSock.socket,
      Buffer.alloc(0),
    );
    assert.equal(fakeWss.upgraded, 0);
    assert.equal(fakeSock.destroyed, true);
    assert.match(fakeSock.response, /^HTTP\/1\.1 401 Unauthorized/);
  });

  test("wrong-token guesses collapse into one throttled journal line (#1224 review)", () => {
    const fakeWss = makeFakeWss();
    const lines: string[] = [];
    const handler = createUpgradeHandler(fakeWss.wss, {
      host: "127.0.0.1",
      expectedToken: EXPECTED,
      rejectionLog: createRejectionLog({ warn: (m) => lines.push(m) }),
    });
    for (let i = 0; i < 5; i++) {
      const fakeSock = makeFakeSocket();
      handler(makeReq("/?token=wrong"), fakeSock.socket, Buffer.alloc(0));
      assert.match(
        fakeSock.response,
        /^HTTP\/1\.1 (401 Unauthorized|429 Too Many Requests)/,
      );
    }
    assert.equal(lines.length, 1, lines.join("\n"));
    assert.match(lines[0], /WebSocket upgrade refusal/);
  });
});
