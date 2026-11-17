import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  TRUST_GRANT_SESSION,
  grantWorkspaceTrust,
  trustGrantRemediation,
  type TrustGrantIpc,
} from "./trustGrant.js";

/** One recorded IPC call: the method name and the params it carried. */
interface Call {
  method: string;
  params?: any;
}

/**
 * Fake IPC that records the full call ORDER (connect / request / disconnect).
 * `failOn` makes a single method reject, so the failure paths are drivable.
 */
function makeIpc(opts: { failOn?: string } = {}) {
  const log: string[] = [];
  const calls: Call[] = [];
  let disconnects = 0;
  const ipc: TrustGrantIpc = {
    async connect(socketPath: string) {
      log.push("connect");
      calls.push({ method: "connect", params: socketPath });
    },
    async request<T = unknown>(method: string, params?: unknown) {
      log.push(`request:${method}`);
      calls.push({ method, params });
      if (opts.failOn === method) {
        throw new Error(`${method} refused`);
      }
      if (method === "trust.add") {
        return {
          success: true,
          entry: {
            canonical_path: "/repo",
            path_sha256: "a".repeat(64),
            scope: (params as any).scope,
            via: "web",
          },
          enabled: true,
          warning: null,
        } as T;
      }
      return { session_id: "home" } as T;
    },
    async disconnect() {
      log.push("disconnect");
      disconnects += 1;
    },
  };
  return {
    ipc,
    log,
    calls,
    methods: () =>
      calls.filter((c) => c.method !== "connect").map((c) => c.method),
    get disconnects() {
      return disconnects;
    },
  };
}

const OPTS = {
  socketPath: "/tmp/throwaway/kervan.sock",
  path: "/repo",
  scope: "full" as const,
  cwd: "/daemon/home",
};

describe("grantWorkspaceTrust — call order (#435)", () => {
  test("handshake FIRST, then the gated write, then close", async () => {
    const fake = makeIpc();
    const res = await grantWorkspaceTrust(fake.ipc, OPTS);

    assert.deepEqual(fake.log, [
      "connect",
      "request:initialize",
      "request:trust.add",
      "disconnect",
    ]);
    assert.equal(
      fake.methods()[0],
      "initialize",
      "the daemon rejects anything before initialize",
    );
    assert.equal(fake.methods()[1], "trust.add", "the write is second");
    assert.equal(fake.disconnects, 1, "exactly one close");
    assert.equal(res.success, true);
    assert.equal(res.entry?.via, "web");
  });

  test("initialize uses the gate-exempt `home` session, never the granted workspace", async () => {
    const fake = makeIpc();
    await grantWorkspaceTrust(fake.ipc, OPTS);

    const init = fake.calls.find((c) => c.method === "initialize");
    assert.equal(init?.params.shared_session_id, TRUST_GRANT_SESSION);
    assert.equal(init?.params.shared_session_id, "home");
    assert.deepEqual(init?.params.settings, {});
    assert.equal(init?.params.cwd, OPTS.cwd);
    assert.notEqual(
      init?.params.cwd,
      OPTS.path,
      "the granted path must not be the connection's cwd",
    );
    // The socket is the daemon's, unchanged.
    assert.equal(fake.calls[0].params, OPTS.socketPath);
  });

  test("trust.add carries via=web and the operator's scope verbatim", async () => {
    for (const scope of ["full", "read-only"] as const) {
      const fake = makeIpc();
      await grantWorkspaceTrust(fake.ipc, { ...OPTS, scope });
      const add = fake.calls.find((c) => c.method === "trust.add");
      assert.equal(fake.methods()[1], "trust.add");
      assert.deepEqual(add?.params, {
        path: OPTS.path,
        scope,
        via: "web",
      });
    }
  });
});

describe("grantWorkspaceTrust — failure paths", () => {
  test("a refused trust.add still closes (once) and propagates", async () => {
    const fake = makeIpc({ failOn: "trust.add" });
    await assert.rejects(
      () => grantWorkspaceTrust(fake.ipc, OPTS),
      /trust\.add refused/,
    );
    assert.equal(fake.disconnects, 1, "the failed grant never leaks a socket");
    assert.deepEqual(fake.log, [
      "connect",
      "request:initialize",
      "request:trust.add",
      "disconnect",
    ]);
  });

  test("a refused initialize never reaches trust.add and still closes", async () => {
    const fake = makeIpc({ failOn: "initialize" });
    await assert.rejects(
      () => grantWorkspaceTrust(fake.ipc, OPTS),
      /initialize refused/,
    );
    assert.equal(
      fake.methods().includes("trust.add"),
      false,
      "no gated write after a failed handshake",
    );
    assert.equal(fake.disconnects, 1);
  });

  test("a close error never masks the grant outcome", async () => {
    const fake = makeIpc();
    fake.ipc.disconnect = async () => {
      throw new Error("EPIPE");
    };
    const res = await grantWorkspaceTrust(fake.ipc, OPTS);
    assert.equal(res.success, true, "a successful grant stays successful");
  });
});

describe("grantWorkspaceTrust — daemon first-frame rule (#435 regression)", () => {
  test("a fake that enforces the handshake admits the grant", async () => {
    // Minimal model of kervan-core/src/ipc/lifecycle.rs: anything before
    // `initialize` is answered with that exact error and the connection dies.
    const trace: string[] = [];
    let initialized = false;
    const ipc: TrustGrantIpc = {
      async connect() {
        trace.push("connect");
      },
      async request<T = unknown>(method: string, params?: unknown) {
        trace.push(method);
        if (!initialized && method !== "initialize") {
          initialized = false;
          throw new Error("Expected 'initialize' as first request");
        }
        if (method === "initialize") {
          initialized = true;
          return { session_id: (params as any).shared_session_id } as T;
        }
        if (method === "trust.add") {
          return { success: true, entry: { via: "web" } } as T;
        }
        throw new Error(`Unknown method: ${method}`);
      },
      async disconnect() {
        trace.push("disconnect");
      },
    };

    const res = await grantWorkspaceTrust(ipc, OPTS);
    assert.equal(res.success, true);
    assert.deepEqual(trace, [
      "connect",
      "initialize",
      "trust.add",
      "disconnect",
    ]);
  });
});

describe("trustGrantRemediation", () => {
  test("names the host command before the reload", () => {
    const text = trustGrantRemediation("/repo");
    assert.match(text, /kervan trust add '\/repo'/);
    assert.ok(
      text.indexOf("kervan trust add") < text.indexOf("kervan config reload"),
      "the grant command must come first",
    );
  });
});
