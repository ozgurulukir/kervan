/**
 * Guards the issue #606 type unification: gateway-local copies of canonical
 * RPC payload shapes must not drift back in. Assignments compile only while
 * the gateway re-exports remain structurally identical to the definitions in
 * protocol/payloads.ts.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import type * as Canonical from "../protocol/payloads.js";
import type * as Gateway from "./types.js";

test("gateway payload re-exports match canonical payload definitions", () => {
  const canonicalTool: Canonical.ToolInfo = {
    name: "t",
    description: "d",
    type: "builtin",
  };
  const gatewayTool: Gateway.ToolInfo = canonicalTool;
  const backToCanonical: Canonical.ToolInfo = gatewayTool;
  assert.deepEqual(backToCanonical, canonicalTool);

  const canonicalGit: Canonical.GitStatusResult = {
    branch: "main",
    has_changes: false,
    staged_files: [],
    modified_files: [],
    untracked_files: [],
  };
  const gatewayGit: Gateway.GitStatusResult = canonicalGit;
  const backToCanonicalGit: Canonical.GitStatusResult = gatewayGit;
  assert.deepEqual(backToCanonicalGit, canonicalGit);

  // Detached HEAD is a real wire state: the Rust side serializes
  // `Option<String>`, so `null` must stay assignable to the canonical type.
  const detachedGit: Canonical.GitStatusResult = {
    branch: null,
    has_changes: false,
    staged_files: [],
    modified_files: [],
    untracked_files: [],
  };
  const detachedGateway: Gateway.GitStatusResult = detachedGit;
  assert.equal(detachedGateway.branch, null);
});
