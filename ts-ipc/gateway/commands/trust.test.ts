// #1317 — /trust chat mirror must honour `--` and reject flag-like tokens
// before `--`, matching `kervan-core/src/trust_cli.rs`.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { handleGatewayTrust } from "./trust.js";
import { plainFormatter } from "../formatters/plain.js";
import type { IpcTarget } from "../commandBridge.js";

function makeClient(
  handler: (method: string, params?: unknown) => Promise<unknown>,
) {
  const calls: Array<{ method: string; params: unknown }> = [];
  const client: IpcTarget = {
    async request(method: string, params?: unknown) {
      calls.push({ method, params });
      return (await handler(method, params)) as never;
    },
  };
  return { client, calls };
}

const fmtError = (prefix: string, detail: string) => `${prefix}: ${detail}`;

describe("handleGatewayTrust (#1317) — -- separator and flag rejection", () => {
  it("revoke -- --weird sends the stripped target and prints it on not-found", async () => {
    const { client, calls } = makeClient(async () => ({ removed: null }));
    const out = await handleGatewayTrust(
      "revoke -- --weird",
      client,
      plainFormatter,
      fmtError,
    );
    assert.deepEqual(calls, [
      { method: "trust.revoke", params: { target: "--weird" } },
    ]);
    assert.match(out, /--weird/);
    assert.doesNotMatch(out, /-- --weird/);
  });

  it("add -- --weird-dir treats the dash-prefixed token as a path", async () => {
    const { client, calls } = makeClient(async () => ({
      entry: {
        canonical_path: "/tmp/--weird-dir",
        scope: "full",
        path_sha256: "abcdef0123456789",
      },
    }));
    await handleGatewayTrust(
      "add -- --weird-dir",
      client,
      plainFormatter,
      fmtError,
    );
    assert.deepEqual(calls, [
      { method: "trust.add", params: { path: "--weird-dir", via: "gateway" } },
    ]);
  });

  it("add --scope=read-only -- --weird-dir preserves scope and path", async () => {
    const { client, calls } = makeClient(async () => ({
      entry: {
        canonical_path: "/tmp/--weird-dir",
        scope: "read-only",
        path_sha256: "abcdef0123456789",
      },
    }));
    await handleGatewayTrust(
      "add --scope=read-only -- --weird-dir",
      client,
      plainFormatter,
      fmtError,
    );
    assert.deepEqual(calls, [
      {
        method: "trust.add",
        params: { path: "--weird-dir", scope: "read-only", via: "gateway" },
      },
    ]);
  });

  it("rejects unknown flags before -- in add and revoke", async () => {
    const { client, calls } = makeClient(async () => ({}));
    const addOut = await handleGatewayTrust(
      "add --bogus /ws",
      client,
      plainFormatter,
      fmtError,
    );
    assert.match(addOut, /Unrecognized flag.*--bogus/);
    const revokeOut = await handleGatewayTrust(
      "revoke --json",
      client,
      plainFormatter,
      fmtError,
    );
    assert.match(revokeOut, /Unrecognized flag.*--json/);
    assert.equal(calls.length, 0);
  });

  it("rejects dangling or invalid --scope values", async () => {
    const { client, calls } = makeClient(async () => ({}));
    for (const args of [
      "add /ws --scope",
      "add /ws --scope=",
      "add /ws --scope --json",
    ]) {
      const out = await handleGatewayTrust(
        args,
        client,
        plainFormatter,
        fmtError,
      );
      assert.match(out, /Usage:.*\/trust add/, args);
    }
    const invalid = await handleGatewayTrust(
      "add /ws --scope bogus",
      client,
      plainFormatter,
      fmtError,
    );
    assert.match(invalid, /Invalid scope.*bogus/);
    assert.equal(calls.length, 0);
  });

  it("preserves paths with spaces in add and revoke", async () => {
    const { client, calls } = makeClient(async () => ({
      entry: {
        canonical_path: "/home/user/my project",
        scope: "full",
        path_sha256: "abcdef0123456789",
      },
      removed: { canonical_path: "/home/user/my project" },
    }));
    await handleGatewayTrust(
      "add /home/user/my project",
      client,
      plainFormatter,
      fmtError,
    );
    await handleGatewayTrust(
      "revoke /home/user/my project",
      client,
      plainFormatter,
      fmtError,
    );
    assert.deepEqual(calls, [
      {
        method: "trust.add",
        params: { path: "/home/user/my project", via: "gateway" },
      },
      {
        method: "trust.revoke",
        params: { target: "/home/user/my project" },
      },
    ]);
  });
});
