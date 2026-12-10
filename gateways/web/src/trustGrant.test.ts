import assert from "node:assert/strict";
import { describe, test } from "node:test";
import type {
  InitializeResult,
  IpcMethodMap,
  TrustMutationResult,
} from "kervan-ipc";
import {
  TRUST_GRANT_SESSION,
  grantWorkspaceTrust,
  trustGrantRemediation,
  type TrustGrantIpc,
} from "./trustGrant.js";

/**
 * One recorded IPC call, discriminated by method so recorded params are
 * typed per method (#1030): assertion sites narrow with a type guard
 * instead of casting `any`.
 */
type Call =
  | { method: "connect"; params: string }
  | { method: "initialize"; params?: IpcMethodMap["initialize"]["params"] }
  | { method: "trust.add"; params?: IpcMethodMap["trust.add"]["params"] };

type TrustScope = NonNullable<TrustMutationResult["entry"]>["scope"];

/** Find a recorded call narrowed to its method variant (#1030). */
function findCall<M extends Call["method"]>(
  calls: Call[],
  method: M,
): Extract<Call, { method: M }> | undefined {
  return calls.find(
    (c): c is Extract<Call, { method: M }> => c.method === method,
  );
}

/**
 * The complete daemon-shaped TrustMutationResult both fakes return
 * (#1030): one builder so the two fakes cannot drift apart on
 * required fields (`hint`, `warning: null`, entry shape).
 */
function fakeTrustMutationResult(
  scope: TrustScope | undefined,
): TrustMutationResult {
  return {
    success: true,
    enabled: true,
    warning: null,
    hint: "workspace trusted; new sessions in this workspace are admitted now",
    entry: {
      path_sha256: "a".repeat(64),
      canonical_path: "/repo",
      scope: scope ?? "read-only",
      added_at: "2026-01-01T00:00:00Z",
      via: "web",
      trust_model_version: 1,
    },
  };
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
    // Keyed-generic like the production interface (#1024): results are
    // built as complete protocol-shaped literals first, so a required
    // field added to TrustMutationResult/InitializeResult fails
    // typecheck here instead of passing silently through an `as T` cast.
    async request<M extends "initialize" | "trust.add">(
      method: M,
      params?: IpcMethodMap[M]["params"],
    ): Promise<IpcMethodMap[M]["result"]> {
      log.push(`request:${method}`);
      // The keyed-generic signature erases per-method params at this
      // boundary; cast once here so assertion sites stay cast-free.
      if (method === "initialize") {
        calls.push({
          method,
          params: params as IpcMethodMap["initialize"]["params"],
        });
      } else {
        calls.push({
          method,
          params: params as IpcMethodMap["trust.add"]["params"],
        });
      }
      if (opts.failOn === method) {
        throw new Error(`${method} refused`);
      }
      if (method === "trust.add") {
        const addParams = params as IpcMethodMap["trust.add"]["params"];
        return fakeTrustMutationResult(
          addParams.scope,
        ) as IpcMethodMap[M]["result"];
      }
      const initResult: InitializeResult = {
        session_id: "home",
        model: "test-model",
      };
      return initResult as IpcMethodMap[M]["result"];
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

    const init = findCall(fake.calls, "initialize");
    assert.equal(init?.params?.shared_session_id, TRUST_GRANT_SESSION);
    assert.equal(init?.params?.shared_session_id, "home");
    assert.deepEqual(init?.params?.settings, {});
    assert.equal(init?.params?.cwd, OPTS.cwd);
    assert.notEqual(
      init?.params?.cwd,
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
      const add = findCall(fake.calls, "trust.add");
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
      // Keyed-generic with complete protocol-shaped results (#1024),
      // same drift pin as makeIpc above.
      async request<M extends "initialize" | "trust.add">(
        method: M,
        params?: IpcMethodMap[M]["params"],
      ): Promise<IpcMethodMap[M]["result"]> {
        trace.push(method);
        if (!initialized && method !== "initialize") {
          initialized = false;
          throw new Error("Expected 'initialize' as first request");
        }
        if (method === "initialize") {
          initialized = true;
          const initParams = params as IpcMethodMap["initialize"]["params"];
          const initResult: InitializeResult = {
            session_id: initParams.shared_session_id ?? "home",
            model: "test-model",
          };
          return initResult as IpcMethodMap[M]["result"];
        }
        if (method === "trust.add") {
          const addParams = params as IpcMethodMap["trust.add"]["params"];
          return fakeTrustMutationResult(
            addParams.scope,
          ) as IpcMethodMap[M]["result"];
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
